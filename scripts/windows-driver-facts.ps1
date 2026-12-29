# Reports facts about PEAK's Windows CAN driver, so bootCAN's setup can rely on
# real values instead of guesses.
#
# HOW TO RUN
#   1. Plug in your PEAK adapter if you have one, and close PCAN-View and any
#      other CAN program.
#   2. Save this file in your Downloads folder.
#   3. Open the Start menu, type "Windows PowerShell" and open it normally. You
#      do not need "Run as administrator". Do not pick the one marked (x86).
#   4. Paste this line and press Enter:
#
#      powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$env:USERPROFILE\Downloads\windows-driver-facts.ps1"
#
#      "-ExecutionPolicy Bypass" applies to this one run only. It does not change
#      any setting on the PC.
#   5. Wait for "End of report". It downloads about 182 MB, so this can take a
#      few minutes. To stop early press Ctrl+C rather than closing the window,
#      so the download gets deleted.
#   6. Copy everything from the "Date:" line to the "End of report" line. Leave
#      out the "PS C:\Users\..." prompt lines, which can show your user name.
#
#   If PEAK's driver is not installed yet, run this once before installing it
#   and once after. Do not uninstall anything just for this.
#
# WHAT IT DOES
#   It reads version information and downloads PEAK's driver installer from
#   https://www.peak-system.com to check its signature. It never runs or
#   installs it. The download goes in a new temporary folder that is deleted
#   again. It does not print your user name, computer name or serial numbers.
#
# Keep this file plain ASCII and compatible with Windows PowerShell 5.1.

$ErrorActionPreference = 'Stop'

$DownloadUrl = 'https://www.peak-system.com/quick/DrvSetup'
$AllowedHost = 'www.peak-system.com'
$InstallerName = 'PeakOemDrv.exe'
$ServiceName = 'PCAN_USB'

# ---------------------------------------------------------------------------
# Output
# ---------------------------------------------------------------------------

# Error messages can contain paths, so every line goes through here.
# -Exact is for values that are facts to collect (certificate names, zip entry
# names, installed product names and versions). A user or computer name can be
# an ordinary word, and replacing it there would change the fact.
function Hide-PersonalInfo([string]$Text, [switch]$Exact) {
    $Text = $Text -replace '[\x00-\x1F\x7F]+', ' '
    $Text = $Text -replace '([A-Za-z]:\\Users\\)[^\\"'']+', '$1<user>'
    if ($Exact) { return $Text }
    if ($env:USERNAME) {
        $pattern = '(?<![A-Za-z0-9])' + [regex]::Escape($env:USERNAME) + '(?![A-Za-z0-9])'
        $Text = $Text -replace $pattern, '<user>'
    }
    if ($env:COMPUTERNAME) {
        $pattern = '(?<![A-Za-z0-9])' + [regex]::Escape($env:COMPUTERNAME) + '(?![A-Za-z0-9])'
        $Text = $Text -replace $pattern, '<computer>'
    }
    return $Text
}

function Write-Line([string]$Text, [switch]$Exact) {
    Write-Host (Hide-PersonalInfo $Text -Exact:$Exact)
}

function Write-Fact([string]$Name, $Value, [switch]$Exact) {
    if ($null -eq $Value -or "$Value" -eq '') { $Value = '(none)' }
    Write-Line ('  ' + $Name + ': ' + $Value) -Exact:$Exact
}

# Runs one check. A failure is reported and the next check still runs.
function Invoke-Check([string]$Title, [scriptblock]$Check) {
    Write-Line ''
    Write-Line $Title
    try {
        & $Check | Out-Null
    } catch {
        Write-Fact 'THIS CHECK FAILED' $_.Exception.GetBaseException().Message
    }
}

# ---------------------------------------------------------------------------
# Download
# ---------------------------------------------------------------------------

function Test-PeakUrl([Uri]$Url) {
    return ($Url.IsAbsoluteUri -and
        $Url.Scheme -eq 'https' -and
        $Url.Host -eq $AllowedHost -and
        $Url.IsDefaultPort -and
        $Url.UserInfo -eq '')
}

# Follows redirects by hand so that each address is checked before it is used.
function Open-PeakDownload([string]$StartUrl) {
    $url = [Uri]$StartUrl
    for ($hop = 0; $hop -le 5; $hop++) {
        if (-not (Test-PeakUrl $url)) {
            throw ('Refused an address outside https://' + $AllowedHost + ': ' + $url)
        }
        Write-Fact 'Address' $url
        $request = [Net.WebRequest]::Create($url)
        $request.AllowAutoRedirect = $false
        $request.Timeout = 30000
        $request.ReadWriteTimeout = 60000
        $response = $request.GetResponse()
        $status = [int]$response.StatusCode
        if ($status -eq 200) { return $response }

        $location = $response.Headers['Location']
        $response.Close()
        if (@(301, 302, 303, 307, 308) -notcontains $status -or -not $location) {
            throw ('Unexpected answer from the website: HTTP ' + $status)
        }
        $url = New-Object System.Uri -ArgumentList $url, $location
    }
    throw 'Too many redirects.'
}

function Save-PeakDownload([string]$StartUrl, [string]$Path) {
    $response = Open-PeakDownload $StartUrl
    $source = $null
    $target = $null
    try {
        $total = $response.ContentLength
        $source = $response.GetResponseStream()
        $target = [IO.File]::Create($Path)
        $buffer = New-Object byte[] 1048576
        $received = [long]0
        $shownMb = -1
        while (($count = $source.Read($buffer, 0, $buffer.Length)) -gt 0) {
            $target.Write($buffer, 0, $count)
            $received += $count
            $mb = [int][Math]::Floor([double]$received / 1000000)
            if ($mb -ne $shownMb) {
                $shownMb = $mb
                $percent = -1
                if ($total -gt 0) { $percent = [int][Math]::Min([double]100, [double]100 * $received / $total) }
                Write-Progress -Activity 'Downloading (it will not be run)' -Status "$mb MB" -PercentComplete $percent
            }
        }
    } finally {
        if ($target) { $target.Dispose() }
        if ($source) { $source.Dispose() }
        $response.Close()
        Write-Progress -Activity 'Downloading (it will not be run)' -Completed
    }
    if ($total -ge 0 -and $received -ne $total) {
        throw "The download stopped early: $received of $total bytes."
    }
    Write-Fact 'Downloaded bytes' $received
}

# Lists the zip and unpacks only the installer, to a path chosen here.
function Expand-Installer([string]$ZipPath, [string]$InstallerPath) {
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        Write-Fact 'Files in the zip' $zip.Entries.Count
        foreach ($entry in $zip.Entries) {
            Write-Line ('    ' + $entry.FullName + ' (' + $entry.Length + ' bytes)') -Exact
        }
        $found = @($zip.Entries | Where-Object { $_.Name -eq $InstallerName })
        if ($found.Count -ne 1) {
            throw ('Expected one ' + $InstallerName + ' in the zip, found ' + $found.Count + '.')
        }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($found[0], $InstallerPath)
    } finally {
        $zip.Dispose()
    }
}

function Write-SignatureFacts([string]$Path) {
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    Write-Fact 'Signature status' $signature.Status
    Write-Fact 'Signature message' $signature.StatusMessage
    $certificate = $signature.SignerCertificate
    if ($certificate) {
        Write-Fact 'Signer subject' $certificate.Subject -Exact
        Write-Fact 'Signer issuer' $certificate.Issuer -Exact
        Write-Fact 'Signer valid until' $certificate.NotAfter.ToString('yyyy-MM-dd', [Globalization.CultureInfo]::InvariantCulture)
    } else {
        Write-Fact 'Signer subject' $null
    }
}

function Remove-OwnFolder([string]$Path) {
    # A virus scanner can hold a new file open for a moment, so try a few times.
    for ($try = 1; $try -le 10; $try++) {
        try {
            if ([IO.Directory]::Exists($Path)) { [IO.Directory]::Delete($Path, $true) }
            Write-Fact 'Temporary folder deleted' 'yes'
            return
        } catch {
            $reason = $_.Exception.GetBaseException().Message
            [Threading.Thread]::Sleep(1000)
        }
    }
    Write-Fact 'Temporary folder deleted' ('NO. ' + $reason)
    Write-Line ('  Please delete the folder ' + [IO.Path]::GetFileName($Path) + ' in %TEMP% yourself.')
}

# ---------------------------------------------------------------------------
# Installed files
# ---------------------------------------------------------------------------

function Get-FileVersion([string]$Path) {
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($Path)
    return ('{0}.{1}.{2}.{3}' -f $info.FileMajorPart, $info.FileMinorPart, $info.FileBuildPart, $info.FilePrivatePart)
}

# 32-bit PowerShell on 64-bit Windows is silently shown SysWOW64 when it asks
# for System32. "Sysnative" is the way to reach the real folder from there.
function Get-System32Path {
    $folder = 'System32'
    if ([Environment]::Is64BitOperatingSystem -and -not [Environment]::Is64BitProcess) { $folder = 'Sysnative' }
    return [IO.Path]::Combine($env:SystemRoot, $folder)
}

function Write-UninstallEntries {
    $places = @(
        @('LocalMachine', 'Registry64', 'all users, 64-bit'),
        @('LocalMachine', 'Registry32', 'all users, 32-bit'),
        @('CurrentUser', 'Default', 'this user')
    )
    if (-not [Environment]::Is64BitOperatingSystem) { $places = @($places[1], $places[2]) }
    $found = 0
    foreach ($place in $places) {
        try {
            $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($place[0], $place[1])
            $list = $base.OpenSubKey('SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall')
            if (-not $list) { continue }
            foreach ($keyName in $list.GetSubKeyNames()) {
                $entry = $list.OpenSubKey($keyName)
                if (-not $entry) { continue }
                $name = [string]$entry.GetValue('DisplayName')
                $publisher = [string]$entry.GetValue('Publisher')
                if (($keyName + '|' + $name + '|' + $publisher) -match 'PEAK\s*-|PeakOem|PCAN') {
                    $found++
                    Write-Fact 'Entry' $name -Exact
                    Write-Fact '  Version' $entry.GetValue('DisplayVersion') -Exact
                    Write-Fact '  Publisher' $publisher
                    Write-Fact '  Registry key' ($keyName + ' (' + $place[2] + ')')
                    Write-Fact '  Hidden from the apps list' ($entry.GetValue('SystemComponent') -eq 1)
                }
                $entry.Close()
            }
        } catch {
            Write-Fact ('Could not read the list for ' + $place[2]) $_.Exception.GetBaseException().Message
        }
    }
    if ($found -eq 0) { Write-Line '  No PEAK entry found.' }
}

# ---------------------------------------------------------------------------
# PCANBasic.dll
# ---------------------------------------------------------------------------

# Loads the DLL by full path and calls only CAN_GetValue, which reads a value
# without connecting to a bus.
$PcanBasicSource = @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class BootcanPcanBasicProbe
{
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, ExactSpelling = true)]
    private static extern IntPtr LoadLibraryExW(string path, IntPtr reserved, uint flags);

    [DllImport("kernel32.dll", CharSet = CharSet.Ansi, SetLastError = true, ExactSpelling = true)]
    private static extern IntPtr GetProcAddress(IntPtr module, string name);

    [DllImport("kernel32.dll", SetLastError = true, ExactSpelling = true)]
    private static extern bool FreeLibrary(IntPtr module);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate uint GetValueFunction(ushort channel, byte parameter, [In, Out] byte[] buffer, uint length);

    private const uint LOAD_LIBRARY_SEARCH_SYSTEM32 = 0x800;

    private static IntPtr module = IntPtr.Zero;
    private static GetValueFunction getValue;

    private static Exception LastError(string what)
    {
        int code = Marshal.GetLastWin32Error();
        return new InvalidOperationException(
            what + ": Windows error " + code + ", " + new Win32Exception(code).Message);
    }

    public static void Load(string path)
    {
        module = LoadLibraryExW(path, IntPtr.Zero, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if (module == IntPtr.Zero) throw LastError("The DLL did not load");
        IntPtr address = GetProcAddress(module, "CAN_GetValue");
        if (address == IntPtr.Zero) throw LastError("CAN_GetValue is missing");
        getValue = (GetValueFunction)Marshal.GetDelegateForFunctionPointer(address, typeof(GetValueFunction));
    }

    public static uint GetValue(ushort channel, byte parameter, byte[] buffer)
    {
        return getValue(channel, parameter, buffer, (uint)buffer.Length);
    }

    public static void Unload()
    {
        getValue = null;
        if (module != IntPtr.Zero) FreeLibrary(module);
        module = IntPtr.Zero;
    }
}
'@

function Format-PcanStatus([uint32]$Status) {
    $meaning = 'see PCANBasic.h'
    if ($Status -eq 0) { $meaning = 'OK' }
    if ($Status -eq 0x200) { $meaning = 'driver not loaded' }
    if ($Status -eq 0x1400) { $meaning = 'invalid hardware handle' }
    return ('0x{0:X} ({1})' -f $Status, $meaning)
}

function Write-PcanBasicFacts([string]$Path) {
    if ([Environment]::Is64BitOperatingSystem -and -not [Environment]::Is64BitProcess) {
        throw 'This is 32-bit PowerShell, which cannot load the 64-bit DLL. Please run again from the one not marked (x86).'
    }
    Add-Type -TypeDefinition $PcanBasicSource
    try {
        [BootcanPcanBasicProbe]::Load($Path)
        Write-Fact 'DLL loads' 'yes'

        # PCAN_API_VERSION (0x05) on channel 0, a text value.
        $buffer = New-Object byte[] 256
        $status = [BootcanPcanBasicProbe]::GetValue(0, 0x05, $buffer)
        Write-Fact 'CAN_GetValue(0x00, 0x05) status' (Format-PcanStatus $status)
        if ($status -eq 0) {
            $text = [Text.Encoding]::ASCII.GetString($buffer).Split([char]0)[0]
            Write-Fact 'API version' $text
        }

        # PCAN_CHANNEL_CONDITION (0x0D) on PCAN_USBBUS1 (0x51), a 32-bit number.
        $buffer = New-Object byte[] 4
        $status = [BootcanPcanBasicProbe]::GetValue(0x51, 0x0D, $buffer)
        Write-Fact 'CAN_GetValue(0x51, 0x0D) status' (Format-PcanStatus $status)
        if ($status -eq 0) {
            $condition = [BitConverter]::ToUInt32($buffer, 0)
            $meaning = 'unknown'
            if ($condition -eq 0) { $meaning = 'no adapter on this channel' }
            if ($condition -eq 1) { $meaning = 'available' }
            if ($condition -eq 2) { $meaning = 'in use' }
            if ($condition -eq 3) { $meaning = 'in use by PCAN-View, can be shared' }
            Write-Fact 'USB channel 1 condition' "$condition ($meaning)"
        }
    } finally {
        [BootcanPcanBasicProbe]::Unload()
    }
}

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------

Write-Line ('Date: ' + [DateTime]::Now.ToString('yyyy-MM-dd HH:mm', [Globalization.CultureInfo]::InvariantCulture))
Write-Line 'bootCAN Windows driver facts'

Invoke-Check '1. Windows' {
    $current = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
    Write-Fact 'Build' ('' + $current.CurrentBuildNumber + '.' + $current.UBR)
    Write-Fact 'Release' $current.DisplayVersion
    # The machine-wide value is the real one even in an emulated process.
    $machine = Get-ItemProperty -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
    Write-Fact 'Architecture' $machine.PROCESSOR_ARCHITECTURE
    Write-Fact 'PowerShell' ('' + $PSVersionTable.PSVersion + ', 64-bit: ' + [Environment]::Is64BitProcess)
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal -ArgumentList $identity
    Write-Fact 'Running as administrator' $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    Write-Fact 'Name' (Get-CimInstance -ClassName Win32_OperatingSystem).Caption
}

Invoke-Check '2. PEAK entries in the installed apps list' {
    Write-UninstallEntries
}

Invoke-Check ('3. Driver service ' + $ServiceName) {
    $path = 'HKLM:\SYSTEM\CurrentControlSet\Services\' + $ServiceName
    if (Test-Path -LiteralPath $path) {
        $service = Get-ItemProperty -LiteralPath $path
        Write-Fact 'Exists' 'yes'
        Write-Fact 'Driver file' $service.ImagePath
        $driver = Get-CimInstance -ClassName Win32_SystemDriver -Filter ("Name='" + $ServiceName + "'")
        Write-Fact 'State' $driver.State
        Write-Fact 'Start mode' $driver.StartMode
    } else {
        Write-Fact 'Exists' 'no'
    }
}

Invoke-Check '4. Official installer from PEAK (downloaded, not run)' {
    # Older Windows 10 setups leave TLS 1.2 off by default. This affects only this process.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $folder = [IO.Path]::Combine([IO.Path]::GetTempPath(), 'bootcan-driver-facts-' + [Guid]::NewGuid().ToString('N'))
    try {
        [IO.Directory]::CreateDirectory($folder) | Out-Null
        $zipPath = [IO.Path]::Combine($folder, 'download.zip')
        $installerPath = [IO.Path]::Combine($folder, $InstallerName)
        Save-PeakDownload $DownloadUrl $zipPath
        Expand-Installer $zipPath $installerPath
        Write-Fact 'Installer version' (Get-FileVersion $installerPath)
        Write-SignatureFacts $installerPath
    } finally {
        Remove-OwnFolder $folder
    }
}

# Last, because a faulty DLL could end PowerShell before later checks run.
Invoke-Check '5. PCANBasic.dll in System32' {
    $path = [IO.Path]::Combine((Get-System32Path), 'PCANBasic.dll')
    if ([IO.File]::Exists($path)) {
        Write-Fact 'Exists' 'yes'
        Write-Fact 'File version' (Get-FileVersion $path)
        Write-PcanBasicFacts $path
    } else {
        Write-Fact 'Exists' 'no'
    }
}

Write-Line ''
Write-Line 'End of report'
