[CmdletBinding()]
param()

# Local-only gate for A2DP Receiver.
#
# This repository must never have a Git remote: every check runs on this
# machine, and nothing is pushed, published, or deployed. CI workflow files are
# retained for a future remote but are not evidence for a local task.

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
    $remotes = @(git remote)
    if ($LASTEXITCODE -ne 0) {
        throw 'git remote failed.'
    }

    if ($remotes.Count -gt 0) {
        throw "This repository is local-only, but a remote is configured: $($remotes -join ', ')."
    }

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
