# The targets a release is built for (tools\release.ps1 builds every one of
# them; -Targets picks some by name).
#
#   Name     the suffix of the package: saltydb-<version>-<Name>
#   Triple   the Rust target
#   Os       windows or linux: decides how it is built on a given host
#            (natively when the host is that system; the Linux targets in a
#            container on any host with Docker) and the names of the programs
#   Archive  zip or tar.gz
#
# To add a target: add an entry here. A new Os or processor needs its build
# worked out in release.ps1 (Build-Target).
@{
    Targets = @(
        @{ Name = "windows-x64"; Triple = "x86_64-pc-windows-msvc"; Os = "windows"; Archive = "zip" }
        @{ Name = "linux-x64"; Triple = "x86_64-unknown-linux-gnu"; Os = "linux"; Archive = "tar.gz" }
    )
}
