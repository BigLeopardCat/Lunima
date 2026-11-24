param([Parameter(Mandatory)][int]$ProcessId, [switch]$Restore, [switch]$Bounds, [switch]$CancelFilePicker, [string]$PickFolder, [int]$X, [int]$Y)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
public static class LunimaWindowTest {
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32")] static extern bool IsIconic(IntPtr window);
    [DllImport("user32")] static extern bool ShowWindowAsync(IntPtr window, int command);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
    [DllImport("user32")] static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32")] static extern IntPtr GetAncestor(IntPtr window, uint flag);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);
    delegate bool EnumWindow(IntPtr hwnd, IntPtr value);
    [DllImport("user32")] static extern bool EnumWindows(EnumWindow callback, IntPtr value);
    [DllImport("user32")] static extern bool EnumChildWindows(IntPtr window, EnumWindow callback, IntPtr value);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32")] static extern IntPtr GetDlgItem(IntPtr window, int id);
    [DllImport("user32")] static extern int GetDlgCtrlID(IntPtr window);
    [DllImport("user32")] static extern bool PostMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern IntPtr SendMessage(IntPtr window, uint message, IntPtr wParam, string lParam);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr window);
    public static void UsePicker(IntPtr owner, string folder) {
        for (int i = 0; i < 160; i++) {
            IntPtr action = IntPtr.Zero;
            EnumWindows(delegate(IntPtr w, IntPtr unused) {
                if (w == owner || GetAncestor(w, 3) != owner || !IsWindowVisible(w)) return true;
                var cls = new StringBuilder(64); GetClassName(w, cls, cls.Capacity);
                if (cls.ToString() != "#32770") return true;
                if (String.IsNullOrEmpty(folder)) {
                    action = GetDlgItem(w, 2);
                } else {
                    IntPtr edit = IntPtr.Zero;
                    EnumChildWindows(w, delegate(IntPtr child, IntPtr ignored) {
                        if (GetDlgCtrlID(child) == 0x480 && IsWindowVisible(child)) edit = child;
                        return edit == IntPtr.Zero;
                    }, IntPtr.Zero);
                    if (edit != IntPtr.Zero && SendMessage(edit, 0x000C, IntPtr.Zero, folder) != IntPtr.Zero)
                        action = GetDlgItem(w, 1);
                }
                return action == IntPtr.Zero;
            }, IntPtr.Zero);
            if (action != IntPtr.Zero && PostMessage(action, 0xF5, IntPtr.Zero, IntPtr.Zero)) return;
            Thread.Sleep(50);
        }
        throw new Exception("No file picker owned by the test window appeared.");
    }
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int maximum);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder text, int maximum);
    public static IntPtr Find(uint pid) {
        IntPtr found = IntPtr.Zero;
        var seen = new StringBuilder();
        EnumWindows(delegate(IntPtr window, IntPtr value) {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == pid) {
                var name = new StringBuilder(256); var cls = new StringBuilder(128);
                GetWindowText(window, name, name.Capacity); GetClassName(window, cls, cls.Capacity);
                seen.AppendFormat(" [{0}, {1}, {2}, iconic={3}]", window, cls, name, IsIconic(window));
                if (name.ToString().EndsWith("Lunima", StringComparison.Ordinal)) found = window;
            }
            return true;
        }, IntPtr.Zero);
        if (found == IntPtr.Zero) throw new Exception("Could not locate the Tauri window." + seen);
        return found;
    }
    [DllImport("user32")] static extern bool GetCursorPos(out Point point);
    [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32")] static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
    public static int[] Bounds(IntPtr window) {
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        Rect rect;
        if (!GetWindowRect(window, out rect)) throw new Exception("Could not read the native window bounds.");
        return new[] { rect.Left, rect.Top, rect.Right - rect.Left, rect.Bottom - rect.Top };
    }
    public static void Restore(IntPtr window) {
        for (int i = 0; i < 40 && !IsIconic(window); i++) Thread.Sleep(25);
        if (!IsIconic(window)) throw new Exception("OS did not minimize the test window, HWND " + window);
        ShowWindowAsync(window, 9);
        for (int i = 0; i < 40 && IsIconic(window); i++) Thread.Sleep(25);
        if (IsIconic(window)) throw new Exception("OS did not restore the test window, HWND " + window);
    }
    public static void Drag(IntPtr window, int x, int y) {
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        var start = new Point { X = x, Y = y };
        ClientToScreen(window, ref start);
        Rect before, after; Point cursor;
        GetWindowRect(window, out before); GetCursorPos(out cursor);
        bool pressed = false;
        try {
            SetWindowPos(window, new IntPtr(-1), 0, 0, 0, 0, 0x13);
            for (int i = 0; i < 40; i++) {
                start = new Point { X = x, Y = y }; ClientToScreen(window, ref start);
                if (GetAncestor(WindowFromPoint(start), 2) == window) break;
                Thread.Sleep(25);
            }
            if (GetAncestor(WindowFromPoint(start), 2) != window) {
                var hit = WindowFromPoint(start); var cls = new StringBuilder(128); GetClassName(hit, cls, cls.Capacity);
                throw new Exception(String.Format("Test window is obscured. Origin {0},{1}, point {2},{3}, hit {4}, root {5}, expected {6}.",
                    before.Left, before.Top, start.X, start.Y, cls, GetAncestor(hit, 2), window));
            }
            SetCursorPos(start.X, start.Y); Thread.Sleep(60);
            if (GetAncestor(WindowFromPoint(start), 2) != window) throw new Exception("Test window lost focus");
            mouse_event(2, 0, 0, 0, UIntPtr.Zero); pressed = true;
            for (int i = 1; i <= 6; i++) { Thread.Sleep(35); SetCursorPos(start.X + 5 * i, start.Y + 3 * i); }
        } finally {
            if (pressed) mouse_event(4, 0, 0, 0, UIntPtr.Zero);
            SetCursorPos(cursor.X, cursor.Y);
            SetWindowPos(window, new IntPtr(-2), 0, 0, 0, 0, 0x13);
        }
        Thread.Sleep(100); GetWindowRect(window, out after);
        if (Math.Abs(after.Left - before.Left) < 12 || Math.Abs(after.Top - before.Top) < 5)
            throw new Exception("Dragging the title bar did not move the native window");
    }
}
'@
$testProcess = Get-Process -Id $ProcessId
if ($testProcess.ProcessName -ne 'lunima-desktop') {
    throw 'Expected the smoke test desktop window.'
}
$testWindow = [LunimaWindowTest]::Find($ProcessId)
if ($CancelFilePicker) { [LunimaWindowTest]::UsePicker($testWindow, $null) }
elseif ($PickFolder) { [LunimaWindowTest]::UsePicker($testWindow, $PickFolder) }
elseif ($Restore) { [LunimaWindowTest]::Restore($testWindow) }
elseif ($Bounds) { ConvertTo-Json -InputObject ([LunimaWindowTest]::Bounds($testWindow)) -Compress }
else { [LunimaWindowTest]::Drag($testWindow, $X, $Y) }
