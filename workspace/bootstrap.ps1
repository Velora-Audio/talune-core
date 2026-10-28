param(
    [string]$Root = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)),
    [switch]$Pull
)

$ErrorActionPreference = "Stop"
$manifest = Get-Content (Join-Path $PSScriptRoot "talune.workspace.json") -Raw | ConvertFrom-Json

foreach ($repo in $manifest.repos) {
    $dest = Join-Path $Root $repo.directory
    if (-not (Test-Path (Join-Path $dest ".git"))) {
        Write-Host "clone $($repo.name)"
        git clone $repo.url $dest
        if ($repo.version) {
            git -C $dest checkout $repo.version
        }
        continue
    }

    if ($Pull) {
        Write-Host "update $($repo.name)"
        git -C $dest fetch --all --tags
        if ($repo.version) {
            git -C $dest checkout $repo.version
        }
        git -C $dest pull --ff-only
    }
}

Write-Host "workspace pronto em $Root"
