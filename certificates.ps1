# Opens HTTPS sites while the part of the certificate stores that policies fill has different access rights.
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force results | Out-Null
$key = 'HKLM:\SOFTWARE\Policies\Microsoft\SystemCertificates'
$sites = [ordered]@{ 'example.com' = 'documentation examples'; 'ladybird.org' = 'Ladybird'; 'www.google.com' = 'Google' }
$script:wrong = 0

function Open-Site($build, $site, $case) {
    $name = "results\$case-$build-$site"
    $p = Start-Process "$build\bin\ladybird.exe" -ArgumentList '--temporary-profile', '--headless=text', "https://$site/" `
        -RedirectStandardOutput "$name.txt" -RedirectStandardError "$name.log" -PassThru
    if (!$p.WaitForExit(60000)) { taskkill /PID $p.Id /T /F | Out-Null; return 'timeout' }
    $text = [string](Get-Content "$name.txt" -Raw)
    if ($text -match 'connect securely') { return 'refused' }
    if ($text -match 'Unable to load the trusted root certificates') { return 'no-roots' }
    if ($text -cmatch $sites[$site]) { return 'loaded' }
    return 'unknown'
}

function Test-Case($case, $build, $expected) {
    foreach ($site in $sites.Keys) {
        $want = if ($expected -is [string]) { $expected } else { $expected[$site] }
        $got = Open-Site $build $site $case
        $mark = if ($got -eq $want) { 'OK   ' } else { $script:wrong++; 'WRONG' }
        Write-Host "$mark $case | $build | $site | $got (expected $want)"
        if ($got -ne $want) { Get-Content "results\$case-$build-$site.txt", "results\$case-$build-$site.log" | Select-Object -First 40 }
    }
}

function New-Rule($sid, $rights, $type) {
    New-Object Security.AccessControl.RegistryAccessRule((New-Object Security.Principal.SecurityIdentifier $sid), $rights, 'ContainerInherit', 'None', $type)
}

if (!(Test-Path $key)) { New-Item $key -Force | Out-Null }
# The first of these is the first program on this machine that reads the stores for us, apart from Windows itself.
foreach ($run in 1..5) {
    $got = Open-Site 'after' 'example.com' "time-$run"
    $line = Select-String -Path "results\time-$run-after-example.com.log" -Pattern 'TRIAL: .*' | Select-Object -First 1
    Write-Host "launch ${run}: $got, $(if ($line) { $line.Matches[0].Value } else { 'no time reported' })"
}
foreach ($store in 'ROOT', 'CA', 'Disallowed') {
    $time = Measure-Command { $s = New-Object Security.Cryptography.X509Certificates.X509Store $store, 'CurrentUser'; $s.Open('ReadOnly'); $script:count = $s.Certificates.Count; $s.Close() }
    Write-Host "$store holds $count certificates, read in $([int]$time.TotalMilliseconds) ms"
}
$original = Get-Acl $key
$original.Access | Format-Table IdentityReference, RegistryRights, AccessControlType | Out-String | Write-Host

Test-Case 'usual-access' 'before' 'loaded'
Test-Case 'usual-access' 'after' 'loaded'

# Only Authenticated Users may read, besides the system and administrators.
$acl = Get-Acl $key
$acl.SetAccessRuleProtection($true, $false)
$acl.Access | ForEach-Object { [void]$acl.RemoveAccessRule($_) }
$acl.AddAccessRule((New-Rule 'S-1-5-18' 'FullControl' 'Allow'))
$acl.AddAccessRule((New-Rule 'S-1-5-32-544' 'FullControl' 'Allow'))
$acl.AddAccessRule((New-Rule 'S-1-5-11' 'ReadKey' 'Allow'))
Set-Acl $key $acl
(Get-Acl $key).Access | Format-Table IdentityReference, RegistryRights, AccessControlType | Out-String | Write-Host
Test-Case 'authenticated-users-only' 'before' 'refused'
Test-Case 'authenticated-users-only' 'after' 'loaded'

# A policy distrusts the roots of one site. Its certificates lead to one root, and through that to another.
$roots = @(Get-ChildItem roots\*.cer | ForEach-Object { New-Object Security.Cryptography.X509Certificates.X509Certificate2 $_.FullName })
$roots += @(Get-ChildItem Cert:\LocalMachine\Root, Cert:\LocalMachine\AuthRoot | Where-Object Subject -match 'O=(ISRG|Internet Security Research Group)')
$roots = @($roots | Sort-Object Thumbprint -Unique)
foreach ($root in $roots) {
    Write-Host "Distrusting $($root.Subject)"
    [IO.File]::WriteAllBytes("$PWD\root.cer", $root.RawData)
    certutil -f -grouppolicy -addstore Disallowed root.cer
    if ($LASTEXITCODE) { throw 'The policy was not written' }
}
Test-Case 'root-distrusted-by-policy' 'after' @{ 'example.com' = 'loaded'; 'ladybird.org' = 'refused'; 'www.google.com' = 'loaded' }
foreach ($root in $roots) { certutil -f -grouppolicy -delstore Disallowed $root.Thumbprint | Out-Null }

# Windows takes longer to open the stores than the time limit.
python slow.py after\bin\ladybird-driver.exe
if ($LASTEXITCODE) { $script:wrong++ }

# Nobody may read. This comes last, since nobody can then change it back with Set-Acl.
$acl = Get-Acl $key
$acl.AddAccessRule((New-Rule 'S-1-1-0' 'QueryValues, EnumerateSubKeys' 'Deny'))
Set-Acl $key $acl
Test-Case 'nobody' 'after' 'no-roots'
Select-String -Path 'results\*.log' -Pattern 'TRIAL: .*' | ForEach-Object { Write-Host "$($_.Filename): $($_.Matches[0].Value)" }
$warning = Select-String -Path 'results\nobody-after-*.log' -Pattern "certificate store"
$warning | ForEach-Object { Write-Host $_.Line }
if (!($warning | Where-Object Line -match 'ROOT of Windows: error 0x80070005')) { $script:wrong++; Write-Host 'WRONG no warning with the error code' }

Write-Host "$script:wrong wrong"
exit [int]($script:wrong -gt 0)
