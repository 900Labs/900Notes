import { readFileSync } from 'node:fs'

// SemVer 2.0.0, including prerelease and build metadata. Numeric prerelease
// identifiers cannot contain leading zeroes; build identifiers can.
const semver = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/
const args = process.argv.slice(2)
if (args.length !== 0 && (args.length !== 2 || args[0] !== '--tag' || !args[1].startsWith('v') || !semver.test(args[1].slice(1)))) {
  console.error('Usage: node scripts/check-version-consistency.mjs [--tag v<semver>]')
  process.exit(1)
}

try {
  const packageJson = JSON.parse(readFileSync('package.json', 'utf8'))
  const packageLock = JSON.parse(readFileSync('package-lock.json', 'utf8'))
  const desktop = JSON.parse(readFileSync('src-tauri/tauri.conf.json', 'utf8'))
  const mobile = JSON.parse(readFileSync('src-tauri/tauri.mobile.conf.json', 'utf8'))
  const cargo = readFileSync('src-tauri/Cargo.toml', 'utf8')
  const cargoVersion = cargo.match(/^version\s*=\s*"([^"]+)"/m)?.[1]

  const versions = new Map([
    ['package.json', packageJson.version],
    ['package-lock.json', packageLock.version],
    ['package-lock root', packageLock.packages?.['']?.version],
    ['Cargo.toml', cargoVersion],
    ['tauri.conf.json', desktop.version],
    ['tauri.mobile.conf.json', mobile.version],
  ])
  const expected = packageJson.version
  if (typeof expected !== 'string' || !semver.test(expected)) {
    console.error(`package.json: invalid or missing version: ${expected ?? 'missing'}`)
    process.exit(1)
  }
  const mismatches = [...versions].filter(([, version]) => version !== expected)
  if (args.length && args[1].slice(1) !== expected) mismatches.push(['release tag', args[1]])
  if (mismatches.length > 0) {
    for (const [file, version] of mismatches) {
      console.error(`${file}: expected ${expected}, found ${version ?? 'missing'}`)
    }
    process.exit(1)
  }
  console.log(`version consistency passed: ${expected}`)
} catch (error) {
  console.error(`version consistency failed: ${error.message}`)
  process.exit(1)
}
