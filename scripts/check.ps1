[CmdletBinding()]
param()

# Local gate for A2DP Receiver.
#
# Runs the same format, lint, test, release-build, and license checks as GitHub
# Actions. CI is the shared gate; this script is the authoritative check before
# a commit or a local release build.

$ErrorActionPreference = 'Stop'
$repositoryRoot = Split-Path -Parent $PSScriptRoot

function Invoke-Step {
    param(
        [Parameter(Mandatory)]
        [string]$Name,

        [Parameter(Mandatory)]
        [scriptblock]$Command
    )

    Write-Host "==> $Name"
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "$Name failed with exit code $LASTEXITCODE."
    }
}

Push-Location $repositoryRoot
try {
    if (-not (Get-Command cargo-deny -ErrorAction SilentlyContinue)) {
        throw 'cargo-deny is not installed. Run: cargo install cargo-deny --locked'
    }

    Invoke-Step 'cargo fmt --all -- --check' {
        cargo fmt --all -- --check
    }

    Invoke-Step 'cargo clippy --workspace --all-targets -- -D warnings' {
        cargo clippy --workspace --all-targets -- -D warnings
    }

    Invoke-Step 'cargo test --workspace' {
        cargo test --workspace
    }

    Invoke-Step 'cargo build --workspace --release --locked' {
        cargo build --workspace --release --locked
    }

    Invoke-Step 'cargo deny check' {
        cargo deny check
    }

    Write-Host 'All local checks passed.'
}
finally {
    Pop-Location
}
