param(
    [Parameter(Mandatory = $true)]
    [string]$Executable,
    [string]$Python
)
$ErrorActionPreference = 'Stop'

# Only the child launched by this script is addressed. No global input.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class FreefallPreviewSmoke {
    private delegate bool EnumCallback(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumCallback callback, IntPtr param);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool IsWindowEnabled(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetClassName(IntPtr hwnd, StringBuilder text, int max);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int max);
    [DllImport("user32.dll", SetLastError=true)] private static extern bool PostMessage(IntPtr hwnd, uint msg, UIntPtr wp, IntPtr lp);
    [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW", CharSet=CharSet.Unicode, SetLastError=true)]
    private static extern IntPtr SendText(IntPtr hwnd, uint msg, UIntPtr wp, string text, uint flags, uint timeout, out UIntPtr result);
    [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW", CharSet=CharSet.Unicode, SetLastError=true)]
    private static extern IntPtr ReadText(IntPtr hwnd, uint msg, UIntPtr wp, StringBuilder text, uint flags, uint timeout, out UIntPtr result);

    private static void Own(IntPtr hwnd, uint pid) {
        uint actual;
        if (hwnd == IntPtr.Zero || GetWindowThreadProcessId(hwnd, out actual) == 0 || actual != pid)
            throw new InvalidOperationException("Window is not owned by the preview process");
    }

    public static IntPtr Find(uint pid, string cls, string title) {
        IntPtr found = IntPtr.Zero;
        EnumWindows(delegate(IntPtr hwnd, IntPtr unused) {
            uint actual;
            if (GetWindowThreadProcessId(hwnd, out actual) == 0 || actual != pid || !IsWindowVisible(hwnd)) return true;
            var name = new StringBuilder(256);
            var text = new StringBuilder(256);
            GetClassName(hwnd, name, name.Capacity);
            GetWindowText(hwnd, text, text.Capacity);
            if (name.ToString() != cls || (!String.IsNullOrEmpty(title) && text.ToString() != title)) return true;
            found = hwnd;
            return false;
        }, IntPtr.Zero);
        return found;
    }

    // Diagnostics contain only the launched preview's top-level windows.
    public static string Describe(uint pid) {
        var output = new StringBuilder();
        EnumWindows(delegate(IntPtr hwnd, IntPtr unused) {
            uint actual;
            if (GetWindowThreadProcessId(hwnd, out actual) == 0 || actual != pid) return true;
            var name = new StringBuilder(256);
            var text = new StringBuilder(256);
            GetClassName(hwnd, name, name.Capacity);
            GetWindowText(hwnd, text, text.Capacity);
            output.AppendLine("class=" + name + " title=" + text + " visible=" + IsWindowVisible(hwnd));
            return true;
        }, IntPtr.Zero);
        return output.Length == 0 ? "(no owned top-level windows on this desktop)" : output.ToString();
    }

    public static IntPtr Control(IntPtr parent, uint pid, int id) {
        Own(parent, pid);
        IntPtr child = GetDlgItem(parent, id);
        Own(child, pid);
        return child;
    }

    public static void Command(IntPtr parent, uint pid, int id) {
        IntPtr child = Control(parent, pid, id);
        if (!IsWindowEnabled(child)) throw new InvalidOperationException("Control is disabled: " + id);
        if (!PostMessage(parent, 0x0111, new UIntPtr((uint)id), child))
            throw new InvalidOperationException("Command could not be posted");
    }

    public static void Set(IntPtr parent, uint pid, int id, string value) {
        IntPtr child = Control(parent, pid, id);
        UIntPtr result;
        if (SendText(child, 0x000C, UIntPtr.Zero, value, 2, 2000, out result) == IntPtr.Zero || result == UIntPtr.Zero)
            throw new InvalidOperationException("Edit control did not accept text");
    }

    public static string Text(IntPtr parent, uint pid, int id) {
        IntPtr child = Control(parent, pid, id);
        var text = new StringBuilder(4097);
        UIntPtr result;
        if (ReadText(child, 0x000D, new UIntPtr((uint)text.Capacity), text, 2, 2000, out result) == IntPtr.Zero)
            throw new InvalidOperationException("Control did not respond");
        return text.ToString();
    }

    public static void Close(IntPtr hwnd, uint pid) {
        Own(hwnd, pid);
        if (!PostMessage(hwnd, 0x0010, UIntPtr.Zero, IntPtr.Zero))
            throw new InvalidOperationException("Close could not be posted");
    }
}
'@

function Wait-Check([string]$Description, [scriptblock]$Check) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        if (& $Check) { Write-Host "Passed: $Description"; return }
        if ($process.HasExited) { throw "Preview exited while checking: $Description (exit $($process.ExitCode))" }
        Start-Sleep -Milliseconds 100
    } while ($watch.Elapsed.TotalSeconds -lt 12)
    $process.Refresh()
    Write-Host "Preview process session: $($process.SessionId); test session: $([Diagnostics.Process]::GetCurrentProcess().SessionId)"
    Write-Host ([FreefallPreviewSmoke]::Describe($childPid))
    throw "Timed out: $Description"
}

function Answer-Start([int]$Answer) {
    [FreefallPreviewSmoke]::Command($window, $childPid, 101)
    Wait-Check 'native acknowledgment dialog' {
        [FreefallPreviewSmoke]::Find($childPid, '#32770', 'Freefall simulation') -ne [IntPtr]::Zero
    }
    $dialog = [FreefallPreviewSmoke]::Find($childPid, '#32770', 'Freefall simulation')
    if ($Python) {
        # Standard MessageBox static text (ID 0xFFFF); inspect only this
        # process's own dialog, and never print the entire text.
        $disclosure = [FreefallPreviewSmoke]::Text($dialog, $childPid, 65535)
        foreach ($required in @('openai:test-model', 'https://api.openai.com/v1/responses', 'synthetic fixture images', 'No actual screen', 'charges')) {
            if (-not $disclosure.Contains($required)) { throw "Cloud consent missing: $required" }
        }
        if ($disclosure.Contains('test-only-credential')) { throw 'Credential exposed in disclosure' }
    }
    [FreefallPreviewSmoke]::Command($dialog, $childPid, $Answer)
    Wait-Check 'acknowledgment dialog dismissed' {
        [FreefallPreviewSmoke]::Find($childPid, '#32770', 'Freefall simulation') -eq [IntPtr]::Zero
    }
}

$exePath = (Resolve-Path -LiteralPath $Executable).Path
if ($Python) {
    # Only this spawned child's environment is changed. Do not access
    # actual vault entries or live credentials. No model request is sent.
    $startInfo = [Diagnostics.ProcessStartInfo]::new($exePath)
    $startInfo.UseShellExecute = $false
    $startInfo.ArgumentList.Add('--cloud-synthetic')
    $startInfo.ArgumentList.Add((Resolve-Path -LiteralPath $Python).Path)
    $startInfo.ArgumentList.Add('openai:test-model')
    $startInfo.Environment['OPENAI_API_KEY'] = 'test-only-credential'
    $process = [Diagnostics.Process]::Start($startInfo)
} else {
    $process = Start-Process -FilePath $exePath -PassThru
}
$childPid = [uint32]$process.Id
try {
    Wait-Check 'native preview window' {
        [FreefallPreviewSmoke]::Find($childPid, 'FreefallNativePreview', 'Freefall — native simulation') -ne [IntPtr]::Zero
    }
    $window = [FreefallPreviewSmoke]::Find($childPid, 'FreefallNativePreview', 'Freefall — native simulation')
    if ([FreefallPreviewSmoke]::IsWindowEnabled([FreefallPreviewSmoke]::Control($window, $childPid, 104))) {
        throw 'Send unexpectedly enabled before approval'
    }
    Answer-Start 7
    Wait-Check 'declined session remains idle' {
        [FreefallPreviewSmoke]::IsWindowEnabled([FreefallPreviewSmoke]::Control($window, $childPid, 101)) -and
        -not [FreefallPreviewSmoke]::IsWindowEnabled([FreefallPreviewSmoke]::Control($window, $childPid, 104))
    }
    Answer-Start 6
    if ($Python) {
        Wait-Check 'authenticated synthetic cloud session ready' {
            [FreefallPreviewSmoke]::Text($window, $childPid, 105) -eq 'Cloud test ready. Only synthetic images are used.' -and
            [FreefallPreviewSmoke]::IsWindowEnabled([FreefallPreviewSmoke]::Control($window, $childPid, 104))
        }
        # Never click Send. This test validates native consent and actual
        # child startup, not live provider calls or model responses.
        [FreefallPreviewSmoke]::Command($window, $childPid, 102)
        Wait-Check 'cloud session stopped' {
            [FreefallPreviewSmoke]::Text($window, $childPid, 105) -eq 'Session closed.'
        }
        Answer-Start 6
        Wait-Check 'second cloud session ready' {
            [FreefallPreviewSmoke]::Text($window, $childPid, 105) -eq 'Cloud test ready. Only synthetic images are used.'
        }
        [FreefallPreviewSmoke]::Close($window, $childPid)
        if (-not $process.WaitForExit(12000)) { throw 'Cloud preview did not close after session stop' }
        if ($process.ExitCode -ne 0) { throw "Cloud preview exit $($process.ExitCode)" }
        Write-Host 'Native cloud consent smoke passed: disclosure, decline, approve, stop, restart, close; no provider request.'
        return
    }
    Wait-Check 'session ready' {
        [FreefallPreviewSmoke]::Text($window, $childPid, 105) -eq 'Simulated session ready.' -and
        [FreefallPreviewSmoke]::IsWindowEnabled([FreefallPreviewSmoke]::Control($window, $childPid, 104))
    }
    [FreefallPreviewSmoke]::Set($window, $childPid, 103, 'synthetic smoke request')
    [FreefallPreviewSmoke]::Command($window, $childPid, 104)
    Wait-Check 'simulated response' {
        [FreefallPreviewSmoke]::Text($window, $childPid, 106).Contains('No screen was read') -and
        [FreefallPreviewSmoke]::Text($window, $childPid, 105) -eq 'Simulated request completed.'
    }
    [FreefallPreviewSmoke]::Command($window, $childPid, 102)
    Wait-Check 'session stopped' {
        [FreefallPreviewSmoke]::Text($window, $childPid, 105) -eq 'Session closed.'
    }
    Answer-Start 6
    Wait-Check 'second session ready' {
        [FreefallPreviewSmoke]::Text($window, $childPid, 105) -eq 'Simulated session ready.'
    }
    [FreefallPreviewSmoke]::Close($window, $childPid)
    if (-not $process.WaitForExit(12000)) { throw 'Preview did not close after session stop' }
    if ($process.ExitCode -ne 0) { throw "Preview exit $($process.ExitCode)" }
    Write-Host 'Native preview smoke passed: decline, approve, request, response, stop, restart, close.'
} finally {
    if (-not $process.HasExited) {
        Stop-Process -Id $childPid -Force -ErrorAction SilentlyContinue
        $null = $process.WaitForExit(5000)
    }
    $process.Dispose()
}
