# Runs the unit tests of the modules whose `unsafe` code calls no system
# function under Miri, which checks every access for undefined behaviour:
#
#   powershell -ExecutionPolicy Bypass -File tools\miri.ps1
#   pwsh tools/miri.ps1
#
# Needs the nightly toolchain with Miri:
#   rustup toolchain install nightly --component miri,rust-src
#
# Some hundred times slower than a build: the modules' own tests alone (the
# pool's scoped tasks, the striped lock, the buffers of stored runs, the
# context carried between threads with the router's place in it).
#
# On Windows the tests run in a Linux container (Docker, the image the
# release is built in): Miri runs the system calls of Linux's locks, not
# those of Windows', and the C sources some crates build need a compiler
# for the system the tests are run as. The first run fetches the toolchain
# and the crates into volumes it keeps (saltydb-miri-*).
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
# (Files and the clock are the system's: the tests here use neither for
# what they check. The pool's threads live as long as the program: not leaks.)
$flags = "-Zmiri-disable-isolation -Zmiri-ignore-leaks"
$runs = @(
    @("saltydb-core", "striped::"),
    @("saltydb-core", "context::"),
    @("saltydb-core", "par::"),
    @("saltydb-store", "mapped::")
)
if ($env:OS -eq "Windows_NT") {
    $image = (Select-String -Path "Dockerfile" -Pattern '^FROM (rust:\S+) AS build').Matches[0].Groups[1].Value
    $steps = @("rustup toolchain install nightly --profile minimal --component miri,rust-src")
    foreach ($run in $runs) {
        $steps += "echo; echo '==> miri: $($run[0]) $($run[1])'; cargo +nightly miri test --locked -p $($run[0]) --lib --target-dir /work/target -- $($run[1]) || exit 1"
    }
    & docker run --rm -v "$($root):/src:ro" -v saltydb-miri-registry:/usr/local/cargo/registry `
        -v saltydb-miri-rustup:/usr/local/rustup -v saltydb-miri-target:/work/target -w /src `
        -e "MIRIFLAGS=$flags" $image sh -c ($steps -join " && ")
    if ($LASTEXITCODE -ne 0) { throw "miri found a fault (exit $LASTEXITCODE)" }
} else {
    $env:MIRIFLAGS = $flags
    foreach ($run in $runs) {
        Write-Host "`n==> miri: $($run[0]) $($run[1])" -ForegroundColor Cyan
        & cargo +nightly miri test --locked -p $run[0] --lib --target-dir target/miri -- $run[1]
        if ($LASTEXITCODE -ne 0) { throw "miri found a fault in $($run[0]) $($run[1]) (exit $LASTEXITCODE)" }
    }
}
Write-Host "`nMiri found nothing." -ForegroundColor Green
