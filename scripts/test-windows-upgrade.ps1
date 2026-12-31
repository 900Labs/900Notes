# Run each installer format on its own disposable Windows runner.
param([Parameter(Mandatory)][ValidateSet('Baseline', 'Upgrade')][string]$Phase)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not $IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Only run on disposable GitHub-hosted Windows runners.'
}

$kind = $env:INSTALLER_FORMAT
if ($kind -eq 'nsis') {
    $filename = '900Notes_1.6.0_x64-setup.exe'
    $expectedHash = '1f7caa44d7e87c0aad173b98ccfebd3b6c4164c877db2789e8baac81cce9d0ac'
} elseif ($kind -eq 'msi') {
    $filename = '900Notes_1.6.0_x64_en-US.msi'
    $expectedHash = '40caf8ab7131fee6ed99e91d93063d347fea8ef70eeea03bac6b83fe77e0aaee'
} else {
    throw 'Expected nsis or msi.'
}
$workspace = Join-Path $env:APPDATA 'com.ninelabs.notes'
$database = Join-Path $workspace '900notes.db'
$snapshot = Join-Path $env:RUNNER_TEMP '900notes-pre-upgrade.json'
$installDir = Join-Path $env:RUNNER_TEMP "900notes-$kind"
$executable = Join-Path $installDir 'notes.exe'

function Install-NotesPackage([string]$Path) {
    $log = Join-Path $env:RUNNER_TEMP "900notes-$Phase.log"
    if ($kind -eq 'nsis') {
        $setup = Start-Process $Path -ArgumentList "/S /D=$installDir" -Wait -PassThru
    } else {
        $arguments = '/i "{0}" /quiet /norestart INSTALLDIR="{1}" /l*v "{2}"' -f $Path,$installDir,$log
        $setup = Start-Process msiexec.exe -ArgumentList $arguments -Wait -PassThru
    }
    if ($setup.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $executable -PathType Leaf)) {
        if (Test-Path $log) { Get-Content $log -Tail 80 }
        throw "$kind $Phase installer exited $($setup.ExitCode), expected $executable"
    }
}

function Assert-NotesVersion([string]$Version) {
    $actual = (Get-Item -LiteralPath $executable).VersionInfo.ProductVersion
    if ($actual -notin @($Version, "$Version.0")) {
        throw "$kind expected installed version $Version, found $actual"
    }
    Write-Host "$kind installed version $actual, executable SHA-256 $((Get-FileHash $executable).Hash)"
}

function Start-NotesAndClose {
    $app = Start-Process $executable -PassThru
    try {
        for ($attempt = 0; $attempt -lt 60; $attempt++) {
            $app.Refresh()
            if ($app.HasExited) { throw "Early app exit $($app.ExitCode)" }
            if ($app.MainWindowTitle -eq '900Notes' -and (Test-Path $database)) {
                Start-Sleep -Seconds 3
                if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(20000) -or $app.ExitCode -ne 0) {
                    throw 'App did not close normally'
                }
                Write-Host "$kind opened 900Notes and closed normally"
                return
            }
            Start-Sleep -Seconds 1
        }
        throw 'Timed out waiting for the app window and database'
    } finally {
        if (-not $app.HasExited) { Stop-Process -Id $app.Id -Force }
    }
}

function Test-NotesFixture([string]$Action) {
    python scripts/windows-upgrade-fixture.py $Action $database $snapshot
    if ($LASTEXITCODE -ne 0) { throw "$kind fixture $Action failed" }
}

if ($Phase -eq 'Baseline') {
    if ((Test-Path $workspace) -or (Test-Path $installDir)) { throw 'Expected a fresh runner' }
    $installer = Join-Path $env:RUNNER_TEMP $filename
    $url = "https://github.com/900Labs/900Notes/releases/download/v1.6.0/$filename"
    curl.exe --fail --location --silent --show-error --retry 3 --output $installer $url
    if ($LASTEXITCODE -ne 0 -or (Get-FileHash $installer).Hash -ne $expectedHash) {
        throw "Failed to verify v1.6.0 installer $filename"
    }
    Write-Host "Verified released $filename SHA-256 $expectedHash"
    Install-NotesPackage $installer
    Assert-NotesVersion '1.6.0'
    Start-NotesAndClose
    Test-NotesFixture seed
    Start-NotesAndClose
    Test-NotesFixture check
} else {
    Assert-NotesVersion '1.6.0'
    Test-NotesFixture check
    $version = (Get-Content -Raw package.json | ConvertFrom-Json).version
    if ([version]$version -le [version]'1.6.0') { throw 'Expected a newer candidate' }
    $candidate = Join-Path "src-tauri/target/release/bundle/$kind" ($filename.Replace('1.6.0', $version))
    Install-NotesPackage (Resolve-Path -LiteralPath $candidate).Path
    Assert-NotesVersion $version
    Test-NotesFixture check
    foreach ($launch in 1..2) {
        Start-NotesAndClose
        Test-NotesFixture check
    }
    Write-Host "$kind v1.6.0 upgrade preserved both notes and both attachments through two launches"
}
