# Publishes the server's image of a release on Docker Hub (tools/release.ps1
# calls it as its last step; by hand for a release that has none yet):
#
#   powershell -ExecutionPolicy Bypass -File tools\publish-image.ps1 -Version 0.9.0-beta.28
#       [-Repository tsalminen/saltydb] [-Image saltydb:release-check] [-Out release] [-NoPush]
#
# The image is the one the release pipeline built and tried the Linux package
# in (saltydb:release-check). It is published only where its server is, to the
# byte, the one in the release's Linux archive, and only once it has started,
# let its administrator in and turned a stranger away. It gets labels (what it
# is, its version, its licence, its sources) and two tags: the version, which
# is never given to another image, and `latest`, the newest release.
#
# -Check looks only whether this machine is signed in to Docker Hub as the
# repository's owner (`docker login -u <owner>`: a browser opens; nothing here
# reads the password or the token). -NoPush does everything but publish.
param(
    [string]$Version,
    [string]$Repository = "tsalminen/saltydb",
    [string]$Image = "saltydb:release-check",
    [string]$Out = "release",
    [switch]$Check,
    [switch]$NoPush
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
function Run($what) { if ($LASTEXITCODE -ne 0) { throw "$what failed (exit $LASTEXITCODE)" } }

# Who is signed in to Docker Hub here, by name alone, or nothing: the names a
# credential store lists, or, where there is none, that the file has an entry.
function Signed-In {
    $folder = if ($env:DOCKER_CONFIG) { $env:DOCKER_CONFIG } else { Join-Path $HOME ".docker" }
    $file = Join-Path $folder "config.json"
    if (-not (Test-Path $file)) { return $null }
    $config = Get-Content -Raw $file | ConvertFrom-Json
    $hub = "https://index.docker.io/v1/"
    if ($config.credsStore) {
        $listed = & "docker-credential-$($config.credsStore)" list; Run "docker-credential-$($config.credsStore) list"
        return ("$listed" | ConvertFrom-Json).$hub
    }
    if ($config.auths -and $config.auths.$hub) { return $Repository.Split('/')[0] }
    return $null
}

$owner = $Repository.Split('/')[0]
if (-not $NoPush) {
    $user = Signed-In
    if ($user -ne $owner) {
        $who = if ($user) { "signed in as $user" } else { "not signed in" }
        throw "this machine is $who at Docker Hub, and $Repository is ${owner}'s: run 'docker login -u $owner' first"
    }
    if ($Check) { Write-Host "signed in to Docker Hub as $owner"; exit 0 }
} elseif ($Check) { exit 0 }
if (-not $Version) { throw "-Version is missing" }

# The same server as in the archive people download.
$name = "saltydb-$Version-linux-x64"
$archive = Join-Path $Out "$name.tar.gz"
if (-not (Test-Path $archive)) { throw "$archive is missing: the image is compared with it" }
$work = Join-Path ([IO.Path]::GetTempPath()) "saltydb-image-check"
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory -Force $work | Out-Null
# (Windows has its own tar; another before it on PATH may not know drive letters.)
$tar = if ($env:OS -eq "Windows_NT") { Join-Path $env:SystemRoot "System32/tar.exe" } else { "tar" }
& $tar -xzf $archive -C $work "$name/bin/saltydb"; Run "tar -x"
$released = (Get-FileHash -Algorithm SHA256 (Join-Path $work "$name/bin/saltydb")).Hash.ToLower()
Remove-Item -Recurse -Force $work
$inside = & docker run --rm --network none --entrypoint sha256sum $Image /usr/local/bin/saltydb; Run "docker run (sha256sum)"
if ("$inside".Split(' ')[0] -ne $released) { throw "the server in $Image is not the one in $archive" }
Write-Host "the image's server is the one in $archive"

# A version's tag stays what it was: whoever pulled it has that image.
$tags = "https://hub.docker.com/v2/repositories/$Repository/tags/$Version"
$there = $false
try { Invoke-RestMethod $tags -TimeoutSec 30 | Out-Null; $there = $true } catch {
    if ([int]$_.Exception.Response.StatusCode -ne 404) { throw }
}
if ($there -and -not $NoPush) { throw "${Repository}:$Version is published already" }

# The labels, on top of the image as it is (no layer of files is added).
$labels = [ordered]@{
    "title" = "SalTyDB"
    "description" = "TM1-compatible in-memory OLAP database server"
    "version" = $Version
    "source" = "https://github.com/SalmTy/SalTyDb"
    "url" = "https://github.com/SalmTy/SalTyDb"
    "documentation" = "https://github.com/SalmTy/SalTyDb/blob/v$Version/docs/installation.md#containers"
    "licenses" = "AGPL-3.0-only"
}
$revision = & git rev-list -n 1 "v$Version"
if ($LASTEXITCODE -eq 0 -and $revision) { $labels["revision"] = "$revision" }
$flags = $labels.GetEnumerator() | ForEach-Object { "--label"; "org.opencontainers.image.$($_.Key)=$($_.Value)" }
"FROM $Image" | & docker build -q @flags -t "${Repository}:$Version" - | Out-Null; Run "docker build (labels)"

# Started as anybody would start it.
$container = "saltydb-image-check"
function Remove-Check {
    $ErrorActionPreference = "Continue"
    & docker rm -f -v $container 2>&1 | Out-Null
    $global:LASTEXITCODE = 0
}
$port = Get-Random -Minimum 20000 -Maximum 30000
$password = [guid]::NewGuid().ToString("N")
Remove-Check
& docker run -d --name $container -p "127.0.0.1:$($port):8080" -e "SALTYDB_ADMIN_PASSWORD=$password" "${Repository}:$Version" | Out-Null; Run "docker run"
try {
    $address = "http://127.0.0.1:$port/api/v1/Configuration/ProductVersion"
    $basic = "Basic " + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes("Admin:$password"))
    $said = $null
    foreach ($i in 1..60) {
        try { $said = (Invoke-RestMethod $address -Headers @{ Authorization = $basic } -TimeoutSec 2).value; break } catch { Start-Sleep -Milliseconds 500 }
    }
    if ($said -ne $Version) { throw "the image's server says it is version '$said', not $Version" }
    $stranger = 0
    try { Invoke-RestMethod $address -TimeoutSec 5 | Out-Null } catch { $stranger = [int]$_.Exception.Response.StatusCode }
    if ($stranger -ne 401) { throw "the image's server answered a stranger ($stranger, not 401)" }
    $user = & docker exec $container id -u; Run "docker exec"
    if ("$user" -ne "10001") { throw "the image's server runs as user $user, not 10001" }
} finally { Remove-Check }
Write-Host "the image starts, lets its administrator in and nobody else, and says it is $Version"

& docker tag "${Repository}:$Version" "${Repository}:latest"; Run "docker tag"
if ($NoPush) { Write-Host "not published (-NoPush): ${Repository}:$Version"; exit 0 }
foreach ($tag in @($Version, "latest")) { & docker push -q "${Repository}:$tag" | Out-Null; Run "docker push (${Repository}:$tag)" }

# What everybody can see now: the tag, without this machine's sign-in.
$seen = $null
foreach ($i in 1..12) {
    try { $seen = Invoke-RestMethod $tags -TimeoutSec 30; break } catch { Start-Sleep -Seconds 5 }
}
if (-not $seen) { throw "${Repository}:$Version was pushed but is not public: see https://hub.docker.com/repository/docker/$Repository/settings" }
Write-Host "published ${Repository}:$Version and ${Repository}:latest: https://hub.docker.com/r/$Repository"
