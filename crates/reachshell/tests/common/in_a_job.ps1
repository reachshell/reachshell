# Runs `connect` in a job of its own, which closes, and ends what is still in it,
# when this script ends. Windows only; used by the tests of the executable.
# $Limits are the job's limit flags. With $Release, the script ends only once a
# file of that name exists, so that a test can look at the job while it lives.
param([string]$Exe, [string]$Invite, [string]$Name, [uint32]$Limits, [string]$Release)
$ErrorActionPreference = 'Stop'
Add-Type -Namespace Reach -Name Job -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true)]
public static extern IntPtr CreateJobObjectW(IntPtr attributes, IntPtr name);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool SetInformationJobObject(IntPtr job, int kind, byte[] information, int length);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
[DllImport("kernel32.dll")]
public static extern IntPtr GetCurrentProcess();
'@
$job = [Reach.Job]::CreateJobObjectW([IntPtr]::Zero, [IntPtr]::Zero)
# JOBOBJECT_EXTENDED_LIMIT_INFORMATION on a 64-bit system; LimitFlags at 16.
$information = New-Object byte[] 144
[BitConverter]::GetBytes($Limits).CopyTo($information, 16)
if (-not [Reach.Job]::SetInformationJobObject($job, 9, $information, $information.Length)) { exit 90 }
if (-not [Reach.Job]::AssignProcessToJobObject($job, [Reach.Job]::GetCurrentProcess())) { exit 91 }
& $Exe connect $Invite --name $Name
$status = $LASTEXITCODE
if ($Release) {
    # Not for ever, should the test be gone.
    $by = (Get-Date).AddSeconds(60)
    while (-not (Test-Path -LiteralPath $Release)) {
        if ((Get-Date) -gt $by) { exit 92 }
        Start-Sleep -Milliseconds 100
    }
}
exit $status
