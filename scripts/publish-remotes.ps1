#requires -Version 5.1
<#
.SYNOPSIS
  Publish reticle to its two remotes: 550D Gitea (origin) first, GitHub (github) second.

.DESCRIPTION
  Iron rule (same as jarvis / skydive-win): code + tags + Gitea Release go to 550D first;
  only after that succeeds do we push to GitHub. GitHub receives main + tags only.

  Steps:
    [1/4] git push origin main ; git push origin --tags
    [2/4] with -WithGiteaRelease: create/update the Gitea Release for v<Version> and
          upload the 7 assets from dist (full setup, zip, reticle.exe, reticle-gui.exe,
          reticle-install.ps1, reticle-codesign.cer, SHA256SUMS.txt); body = docseleases<Version>.md
    [3/4] git push github main ; git push github --tags
    [4/4] verify origin/main == github/main and every tag agrees on both remotes

  Fail-fast: the first failing step stops the script with exit code 1.
  Never forces: no --force / --force-with-lease.
  Idempotent: re-running patches the release and replaces same-named assets.
  Credentials come from `git credential fill` in memory only; never written or echoed.

  NOTE: pure ASCII on purpose (PowerShell 5.1 reads BOM-less UTF-8 as ANSI;
  Chinese text lives in docs/ and CHANGELOG.md, not here).

.PARAMETER Version
  Version without the leading "v" (e.g. 0.8.0). Default: Cargo.toml version.

.PARAMETER WithGiteaRelease
  Also create/update the Gitea Release and upload the assets in dist\.

.PARAMETER Title
  Release title (default: "reticle <Version>").

.PARAMETER SkipGithub
  Stop after the 550D Gitea steps; do not push GitHub.

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\publish-remotes.ps1

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\publish-remotes.ps1 -Version 0.8.0 -WithGiteaRelease
#>
param(
    [string]$Version = "",
    [switch]$WithGiteaRelease,
    [string]$Title = "",
    [switch]$SkipGithub
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Step([string]$name, [scriptblock]$body) {
    Write-Host ""
    Write-Host ("=== " + $name) -ForegroundColor Cyan
    & $body
}

function Ensure($cond, [string]$msg) {
    if (-not $cond) { throw $msg }
}

function Invoke-Git([string[]]$gitArgs) {
    & git @gitArgs
    $code = $LASTEXITCODE
    Ensure ($code -eq 0) (("git " + ($gitArgs -join " ") + " failed (exit " + $code + ")"))
}

function Get-GiteaCredential([string]$hostPort) {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $out = ("protocol=http`nhost=" + $hostPort + "`n`n" | git credential fill 2>$null)
    } finally {
        $ErrorActionPreference = $prev
    }
    $lines = @($out -split "`n")
    $u = (($lines | Where-Object { $_ -like "username=*" }) -replace "^username=", "")
    $p = (($lines | Where-Object { $_ -like "password=*" }) -replace "^password=", "")
    Ensure ($u -and $p) ("no stored credential for " + $hostPort + " (git credential fill)")
    return @{ user = $u; pass = $p }
}

function Get-ReleaseNotes([string]$ver) {
    $rel = Join-Path $root ("docs/releases/v" + $ver + ".md")
    if (Test-Path $rel) {
        return (Get-Content $rel -Raw -Encoding UTF8).Trim()
    }
    $path = Join-Path $root "CHANGELOG.md"
    Ensure (Test-Path $path) "docs/releases and CHANGELOG.md are both missing"
    $text = Get-Content $path -Raw -Encoding UTF8
    $pattern = "(?ms)^## " + [regex]::Escape($ver) + "\b.*?(?=^## |\z)"
    $m = [regex]::Match($text, $pattern)
    Ensure ($m.Success) ("no release notes for " + $ver)
    return $m.Value.Trim()
}

function Invoke-GiteaGet([string]$url, $headers) {
    # 只有 HTTP 404 当作「不存在」返回 $null；401/403/500/断网一律 throw。
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Stop"
    try {
        return Invoke-RestMethod -Uri $url -Headers $headers -Method Get
    } catch {
        $status = $null
        try { $status = [int]$_.Exception.Response.StatusCode } catch {}
        if ($status -eq 404) { return $null }
        throw ("Gitea GET " + $url + " failed (HTTP " + $status + "): " + $_.Exception.Message)
    } finally {
        $ErrorActionPreference = $prev
    }
}

function Post-GiteaAsset([string]$filePath, [string]$assetName, [string]$url, [string]$authB64) {
    Add-Type -AssemblyName System.Net.Http
    $last = @{ code = 0; text = "not attempted" }
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        $client = [System.Net.Http.HttpClient]::new()
        $fs = $null
        $multipart = $null
        try {
            $client.Timeout = [TimeSpan]::FromMinutes(60)
            $client.DefaultRequestHeaders.Authorization =
                [System.Net.Http.Headers.AuthenticationHeaderValue]::new("Basic", $authB64)
            $multipart = [System.Net.Http.MultipartFormDataContent]::new()
            $fs = [System.IO.File]::OpenRead($filePath)
            $fileContent = [System.Net.Http.StreamContent]::new($fs)
            $fileContent.Headers.ContentType =
                [System.Net.Http.Headers.MediaTypeHeaderValue]::new("application/octet-stream")
            $multipart.Add($fileContent, "attachment", $assetName)
            $resp = $client.PostAsync($url, $multipart).GetAwaiter().GetResult()
            $code = [int]$resp.StatusCode
            $text = $resp.Content.ReadAsStringAsync().GetAwaiter().GetResult()
            $last = @{ code = $code; text = $text }
            if ($code -ge 200 -and $code -lt 300) { return $last }
        } catch {
            $last = @{ code = 0; text = $_.Exception.Message }
        } finally {
            if ($null -ne $multipart) { $multipart.Dispose() }
            if ($null -ne $fs) { $fs.Dispose() }
            $client.Dispose()
        }
        if ($attempt -lt 3) {
            $wait = [int][math]::Pow(2, $attempt)
            Write-Host ("  upload attempt " + $attempt + " failed (HTTP " + $last.code + "); retry in " + $wait + "s") -ForegroundColor Yellow
            Start-Sleep -Seconds $wait
        }
    }
    return $last
}

# ---------------------------------------------------------------- 0. inputs
if (-not $Version) {
    $m = Select-String -Path "Cargo.toml" -Pattern '^\s*version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"' | Select-Object -First 1
    Ensure ($null -ne $m) "cannot read the version from Cargo.toml"
    $Version = $m.Matches[0].Groups[1].Value
}
if (-not $Title) { $Title = "reticle " + $Version }
$tag = "v" + $Version
Ensure ((git tag -l $tag) -eq $tag) ("local tag " + $tag + " does not exist")

$originUrl = ((git remote get-url origin) -join "").Trim()
$githubUrl = ((git remote get-url github) -join "").Trim()
Ensure ($originUrl -match "192\.168\.3\.231:3000/yudia/reticle(\.git)?/?$") `
    ("remote 'origin' does not point at 550D Gitea: " + $originUrl)
Ensure ($githubUrl -match "github\.com/yudian0707-bot/reticle(\.git)?/?$") `
    ("remote 'github' does not point at the GitHub repo: " + $githubUrl)

$assetNames = @(
    ("reticle-setup-" + $Version + ".exe"),
    "reticle-win-x64.zip",
    "reticle.exe",
    "reticle-gui.exe",
    "reticle-install.ps1",
    "reticle-codesign.cer",
    "SHA256SUMS.txt"
)
if ($WithGiteaRelease) {
    foreach ($n in $assetNames) {
        Ensure (Test-Path ("dist/" + $n)) ("missing asset: dist/" + $n + " (build it first)")
    }
}

Write-Host ("version  " + $Version + "   tag " + $tag)
Write-Host ("origin   " + $originUrl)
Write-Host ("github   " + $githubUrl)
Write-Host ("release  " + $WithGiteaRelease + "   assets " + $assetNames.Count)

# ---------------------------------------------------- 1. push to 550D first
Step ("[1/4] push main + all tags to 550D Gitea (origin)") {
    Invoke-Git @("push", "origin", "main")
    Invoke-Git @("push", "origin", "--tags")
}

# --------------------------------------------- 2. Gitea Release + assets
if ($WithGiteaRelease) {
    Step ("[2/4] Gitea Release " + $tag + " + " + $assetNames.Count + " assets") {
        $cred = Get-GiteaCredential "192.168.3.231:3000"
        $authB64 = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($cred.user + ":" + $cred.pass))
        $headers = @{ Authorization = "Basic " + $authB64 }
        $api = "http://192.168.3.231:3000/api/v1/repos/yudia/reticle"
        $notes = Get-ReleaseNotes $Version

        $rel = Invoke-GiteaGet ($api + "/releases/tags/" + $tag) $headers
        if ($null -eq $rel) {
            $bodyObj = @{ tag_name = $tag; target_commitish = "main"; name = $Title; body = $notes; draft = $false; prerelease = $false }
            $json = $bodyObj | ConvertTo-Json -Depth 4
            $rel = Invoke-RestMethod -Uri ($api + "/releases") -Method Post -ContentType "application/json" `
                -Body ([Text.Encoding]::UTF8.GetBytes($json)) -Headers $headers
            Write-Host ("  created Gitea Release id=" + $rel.id)
        } else {
            $patchObj = @{ name = $Title; body = $notes; draft = $false; prerelease = $false }
            $json = $patchObj | ConvertTo-Json -Depth 4
            $rel = Invoke-RestMethod -Uri ($api + "/releases/" + $rel.id) -Method Patch -ContentType "application/json" `
                -Body ([Text.Encoding]::UTF8.GetBytes($json)) -Headers $headers
            Write-Host ("  updated Gitea Release id=" + $rel.id)
        }
        $relId = $rel.id

        $rawAssets = Invoke-RestMethod -Uri ($api + "/releases/" + $relId + "/assets") -Headers $headers
        $assetList = @()
        foreach ($a in $rawAssets) { $assetList += $a }
        $expected = @{}
        foreach ($fname in $assetNames) {
            # 逐项先删旧再传新：中途失败时其余旧资产仍在（不提前删光）。
            foreach ($a in $assetList) {
                if ($a.name -eq $fname) {
                    Invoke-RestMethod -Uri ($api + "/releases/" + $relId + "/assets/" + $a.id) -Method Delete -Headers $headers | Out-Null
                    Write-Host ("  deleted old asset " + $fname)
                }
            }
            $full = (Resolve-Path ("dist/" + $fname)).Path
            $want = [int64](Get-Item $full).Length
            $expected[$fname] = $want
            Write-Host ("  uploading " + $fname + " (" + $want + " B) ...")
            $enc = [uri]::EscapeDataString($fname)
            $up = Post-GiteaAsset $full $fname ($api + "/releases/" + $relId + "/assets?name=" + $enc) $authB64
            Ensure ($up.code -ge 200 -and $up.code -lt 300) ("upload " + $fname + " failed: HTTP " + $up.code + " " + $up.text)
        }

        $after = Invoke-RestMethod -Uri ($api + "/releases/tags/" + $tag) -Headers $headers
        $sizes = @{}
        foreach ($a in $after.assets) { $sizes[$a.name] = [int64]$a.size }
        foreach ($fname in $assetNames) {
            Ensure ($sizes.ContainsKey($fname)) ("Gitea Release is missing asset " + $fname)
            Ensure ($sizes[$fname] -eq $expected[$fname]) ("remote size mismatch for " + $fname + ": " + $sizes[$fname] + " vs " + $expected[$fname])
            Write-Host ("  asset ok " + $fname + " " + $sizes[$fname] + " B")
        }
        Write-Host ("  release: http://192.168.3.231:3000/yudia/reticle/releases/tag/" + $tag)
    }
} else {
    Write-Host ""
    Write-Host "=== [2/4] Gitea Release skipped (pass -WithGiteaRelease to publish it)" -ForegroundColor Yellow
}

# ------------------------------------------------------ 3. then GitHub
if (-not $SkipGithub) {
    Step ("[3/4] push main + all tags to GitHub (github); no GitHub Release") {
        Invoke-Git @("push", "github", "main")
        Invoke-Git @("push", "github", "--tags")
    }
} else {
    Write-Host ""
    Write-Host "=== [3/4] GitHub push skipped (-SkipGithub)" -ForegroundColor Yellow
}

# --------------------------------------------------------- 4. verify both
Step ("[4/4] verify origin/main == github/main and tags agree") {
    $oMain = ((git ls-remote origin refs/heads/main) -join " ").Trim()
    if ($SkipGithub) {
        # -SkipGithub：只核对 origin/main 与本地 HEAD + origin 上的 tag（不碰 github 远端）。
        Ensure ($oMain) "ls-remote returned nothing for origin main"
        $oShaOnly = ($oMain -split "\s+")[0]
        $localShaOnly = ((git rev-parse main) -join "").Trim()
        Write-Host ("  origin/main " + $oShaOnly + " (SkipGithub: github NOT compared)")
        Ensure ($oShaOnly -eq $localShaOnly) ("origin/main " + $oShaOnly + " != local main " + $localShaOnly)
        $oTagsOnly = @((git ls-remote --tags origin) | Where-Object { $_ -match "\srefs/tags/" })
        Ensure ($oTagsOnly.Count -gt 0) "no tags found on origin"
        Write-Host ("  origin tags: " + $oTagsOnly.Count + " refs (SkipGithub)")
    } else {
    $gMain = ((git ls-remote github refs/heads/main) -join " ").Trim()
    Ensure ($oMain -and $gMain) "ls-remote returned nothing for main"
    $oSha = ($oMain -split "\s+")[0]
    $gSha = ($gMain -split "\s+")[0]
    Write-Host ("  origin/main " + $oSha)
    Write-Host ("  github/main " + $gSha)
    Ensure ($oSha -eq $gSha) ("main differs: origin=" + $oSha + " github=" + $gSha)
    $localSha = ((git rev-parse main) -join "").Trim()
    Ensure ($oSha -eq $localSha) ("origin/main " + $oSha + " != local main " + $localSha)

    $oTags = @((git ls-remote --tags origin) | Where-Object { $_ -match "\srefs/tags/" } | ForEach-Object { ($_ -replace "\s+", " ").Trim() } | Sort-Object)
    $gTags = @((git ls-remote --tags github) | Where-Object { $_ -match "\srefs/tags/" } | ForEach-Object { ($_ -replace "\s+", " ").Trim() } | Sort-Object)
    Ensure ($oTags.Count -gt 0) "no tags found on origin"
    Ensure ($oTags.Count -eq $gTags.Count) ("tag count differs: origin=" + $oTags.Count + " github=" + $gTags.Count)
    for ($i = 0; $i -lt $oTags.Count; $i++) {
        Ensure ($oTags[$i] -eq $gTags[$i]) ("tag mismatch: origin [" + $oTags[$i] + "] vs github [" + $gTags[$i] + "]")
    }
    Write-Host ("  tags agree: " + $oTags.Count + " refs on both remotes")
    }
}
Write-Host ""
Write-Host ("DONE: " + $tag + " is on 550D Gitea (origin) and GitHub (github), main + tags verified.") -ForegroundColor Green
