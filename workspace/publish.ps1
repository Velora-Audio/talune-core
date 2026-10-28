param(
    [string]$Owner = "Velora-Audio",
    [ValidateSet("private", "public")]
    [string]$Visibility = "private",
    [switch]$IncludeWorkspace,
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"

gh auth status *> $null
if ($LASTEXITCODE -ne 0) {
    throw "gh nao autenticado. Rode: gh auth login -h github.com -s repo,read:org"
}

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$manifest = Get-Content (Join-Path $PSScriptRoot "talune.workspace.json") -Raw | ConvertFrom-Json

$repos = @($manifest.repos | ForEach-Object {
    [pscustomobject]@{ Name = $_.name; Path = (Join-Path $root $_.directory); Description = "Talune $($_.name)" }
})

if ($IncludeWorkspace) {
    $repos = @([pscustomobject]@{ Name = "velora-audio"; Path = $root; Description = "Velora Audio workspace meta" }) + $repos
}

foreach ($repo in $repos) {
    if (-not (Test-Path (Join-Path $repo.Path ".git"))) {
        Write-Host "skip $($repo.Name): sem git"
        continue
    }

    $remote = git -C $repo.Path remote get-url origin 2>$null
    if (-not $remote) {
        $ghArgs = @("repo", "create", "$Owner/$($repo.Name)", "--$Visibility", "--source", $repo.Path, "--remote", "origin", "--push", "--description", $repo.Description)
        if ($DryRun) {
            Write-Host "gh $($ghArgs -join ' ')"
        } else {
            & gh @ghArgs
        }
    } else {
        Write-Host "remote existe: $($repo.Name)"
    }

    if (-not $DryRun) {
        git -C $repo.Path push origin main
        git -C $repo.Path push origin --tags
    }
}

Write-Host "publish concluido para $Owner"
