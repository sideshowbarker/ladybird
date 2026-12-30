# Lists what of the registry only Authenticated Users may read, and what a process on a restricted token finds.
$ErrorActionPreference = 'Stop'
$feature = Install-WindowsFeature Server-Media-Foundation
Write-Host "Media Foundation: installed $($feature.Success), restart needed $($feature.RestartNeeded)"
$usual = 'S-1-1-0', 'S-1-5-32-545', 'S-1-5-12'
$roots = 'HKLM:\SOFTWARE\Policies', 'HKLM:\SOFTWARE\Classes\MediaFoundation', 'HKLM:\SOFTWARE\Microsoft\Windows Media Foundation',
    'HKLM:\SYSTEM\CurrentControlSet\Services\Dnscache', 'HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip',
    'HKLM:\SYSTEM\CurrentControlSet\Services\WinSock2', 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'
foreach ($root in $roots) {
    if (!(Test-Path $root)) { Write-Host "$root doesn't exist"; continue }
    $keys = @(Get-Item $root) + @(Get-ChildItem $root -Recurse -ErrorAction SilentlyContinue)
    $closed = @($keys | Where-Object {
        try { $sids = $_.GetAccessControl().GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) | Where-Object AccessControlType -eq Allow | ForEach-Object { $_.IdentityReference.Value } } catch { return $true }
        !($sids | Where-Object { $_ -in $usual })
    })
    Write-Host "$root has $($keys.Count) keys, $($closed.Count) of them closed to Users and Everyone"
    $closed | Select-Object -First 15 | ForEach-Object { Write-Host "  $($_.Name): $(($_.GetAccessControl().Access | ForEach-Object { "$($_.IdentityReference)" } | Select-Object -Unique) -join ', ')" }
}
cargo build --release --locked --manifest-path access/Cargo.toml
if ($LASTEXITCODE) { exit 1 }
Write-Host '=== With the usual access rights'
access\target\release\access-check.exe
if ($LASTEXITCODE) { exit 1 }

$key = 'HKLM:\SOFTWARE\Policies\Microsoft\SystemCertificates'
if (!(Test-Path $key)) { New-Item $key -Force | Out-Null }
$acl = Get-Acl $key
$acl.SetAccessRuleProtection($true, $false)
$acl.Access | ForEach-Object { [void]$acl.RemoveAccessRule($_) }
foreach ($rule in @('S-1-5-18', 'FullControl'), @('S-1-5-32-544', 'FullControl'), @('S-1-5-11', 'ReadKey')) {
    $acl.AddAccessRule((New-Object Security.AccessControl.RegistryAccessRule((New-Object Security.Principal.SecurityIdentifier $rule[0]), $rule[1], 'ContainerInherit', 'None', 'Allow')))
}
Set-Acl $key $acl
Write-Host '=== With the policy certificates open to Authenticated Users only'
access\target\release\access-check.exe
exit $LASTEXITCODE
