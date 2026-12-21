# Installs the ResticHub agent of a host from the control plane, or upgrades it (ADR-0057).
#
#   [Net.ServicePointManager]::SecurityProtocol = 'Tls12'
#   & ([scriptblock]::Create((iwr -UseBasicParsing https://cp.example.com/download/agent-install.ps1).Content)) --url https://cp.example.com --token <token>
#
# With --token or --token-file, the script runs `restichub-agent register`. Without a token, it
# upgrades the agent of a registered host with `restichub-agent install-service`. The agent gets
# all the other options.
#
# The script runs in Windows PowerShell 5.1. It runs in the console of a person, so it ends with
# `throw`: `exit` would close that console. The last line runs everything, so a script that the
# network cut off does nothing.

function Save-ResticHubFile {
    param([string] $Url, [string] $Path)

    # The control plane answers 429 or 503 while too many downloads run.
    $deadline = (Get-Date).AddMinutes(10)
    $told = $false
    while ($true) {
        try {
            Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $Path
            return
        } catch {
            $status = 0
            if ($_.Exception.Response) { $status = [int] $_.Exception.Response.StatusCode }
            if (@(429, 503) -notcontains $status) {
                throw "Cannot download ${Url}: $($_.Exception.Message)"
            }
        }
        if ((Get-Date) -gt $deadline) { throw 'The control plane is busy. Try again later.' }
        if (-not $told) { Write-Host 'The control plane is busy. Waiting.' }
        $told = $true
        Start-Sleep -Seconds 10
    }
}

function Install-ResticHubAgent {
    param([string[]] $Options)

    $ErrorActionPreference = 'Stop'
    # The progress bar makes a download slow in Windows PowerShell 5.1.
    $ProgressPreference = 'SilentlyContinue'

    $url = ''
    $register = $false
    $rest = @()
    for ($i = 0; $i -lt $Options.Count; $i++) {
        $option = $Options[$i]
        if ($option -eq '--url') {
            $i++
            $url = $Options[$i]
        } elseif ($option -like '--url=*') {
            $url = $option.Substring('--url='.Length)
        } else {
            if ($option -match '^--token(-file)?(=|$)') { $register = $true }
            $rest += $option
        }
    }
    if ($url -notmatch '^https://.') {
        throw 'Give the address of the control plane: --url https://cp.example.com'
    }
    $url = $url.TrimEnd('/')

    # A 32-bit PowerShell shows the processor of Windows in the second variable.
    if (@($env:PROCESSOR_ARCHITECTURE, $env:PROCESSOR_ARCHITEW6432) -notcontains 'AMD64') {
        throw "There is no agent for the processor $env:PROCESSOR_ARCHITECTURE."
    }
    $identity = [Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not $identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Start PowerShell with "Run as administrator" and run the command again.'
    }
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

    # Only administrators can write in Program Files, so no other account can change the agent
    # before it runs.
    $dir = Join-Path $env:ProgramW6432 "ResticHub-install-$([guid]::NewGuid())"
    New-Item -ItemType Directory -Path $dir | Out-Null
    try {
        Write-Host "Downloading the agent from $url."
        $zip = Join-Path $dir 'agent.zip'
        Save-ResticHubFile "$url/download/restichub-agent-windows-amd64.zip" $zip
        Expand-Archive -Path $zip -DestinationPath $dir

        if ($register) {
            $command = @('register', '--url', $url) + $rest
        } else {
            $command = @('install-service') + $rest
        }
        # Some hosts of PowerShell turn each line of the standard error into an error record.
        $ErrorActionPreference = 'Continue'
        & (Join-Path $dir 'restichub-agent.exe') $command
        if ($LASTEXITCODE -ne 0) { throw "The agent ended with the exit code $LASTEXITCODE." }
    } finally {
        Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Install-ResticHubAgent -Options $args
