# Scan a file with Microsoft Defender in CI and fail if anything is reported.
# An EICAR test file must be detected first, proving that the scan works.
# This tightens the runner's settings; it is not meant for a personal PC.
param([Parameter(Mandatory)][string]$Path)
$ErrorActionPreference = "Stop"
if (-not $env:GITHUB_ACTIONS) { throw "Only for CI: this changes Defender settings." }

$mp = Join-Path $env:ProgramFiles "Windows Defender\MpCmdRun.exe"
$target = (Resolve-Path $Path).Path

# Hosted runners exclude their drives and turn cloud checks off. Undo that.
$excluded = (Get-MpPreference).ExclusionPath
if ($excluded) { Remove-MpPreference -ExclusionPath $excluded -ErrorAction Continue }
Set-MpPreference -MAPSReporting Advanced -ErrorAction Continue
Set-MpPreference -SubmitSamplesConsent SendSafeSamples -ErrorAction Continue
& $mp -SignatureUpdate | Out-Host

$status = Get-MpComputerStatus
if ($status.AntivirusSignatureLastUpdated -lt (Get-Date).AddDays(-2)) { throw "Defender signatures are out of date ($($status.AntivirusSignatureLastUpdated))." }
Write-Host "Signatures $($status.AntivirusSignatureVersion), engine $($status.AMEngineVersion), real-time protection $($status.RealTimeProtectionEnabled)"
Write-Host "Cloud reporting: $((Get-MpPreference).MAPSReporting); exclusions: $((Get-MpPreference).ExclusionPath)"
& $mp -ValidateMapsConnection | Out-Host
if ($LASTEXITCODE) { Write-Host "::warning::Defender cloud protection is unreachable; this scan used local signatures only." }

$eicar = Join-Path $env:RUNNER_TEMP "eicar.com"
Set-Content -Path $eicar -NoNewline -Encoding ascii -Value ('X5O!P%@AP[4\PZX54(P^)7CC)7}$' + 'EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*')
$control = (& $mp -Scan -ScanType 3 -File $eicar -DisableRemediation) -join "`n"
$controlExit = $LASTEXITCODE
Write-Host $control
Remove-Item $eicar -Force -ErrorAction SilentlyContinue
if ($controlExit -ne 2 -or $control -notmatch "EICAR") { throw "Defender did not detect the EICAR test file (exit $controlExit); the scan proves nothing." }

& $mp -Scan -ScanType 3 -File $target -DisableRemediation | Out-Host
if ($LASTEXITCODE) { throw "Microsoft Defender reported $target (exit $LASTEXITCODE)." }
if (-not (Test-Path $target)) { throw "$target was removed during the scan." }
Write-Host "Defender found no threats in $target"
exit 0
