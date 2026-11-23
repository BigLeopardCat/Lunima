param(
    [Parameter(Mandatory)][int]$ProcessId,
    [string]$Screenshot,
    [switch]$Resize
)
$ErrorActionPreference = 'Stop'
Add-Type -ReferencedAssemblies 'System.dll', 'System.Drawing.dll', 'System.Windows.Forms.dll' -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

public static class LunimaFrameTest {
    [StructLayout(LayoutKind.Sequential)] public struct Rect {
        public int left, top, right, bottom;
    }
    [StructLayout(LayoutKind.Sequential)] struct Point { public int x, y; }
    public sealed class PixelLine {
        public string color { get; set; }
        public double backdropFraction { get; set; }
    }
    public sealed class Geometry {
        public Rect window { get; set; }
        public Rect visible { get; set; }
        public Rect client { get; set; }
    }
    public sealed class Frame {
        public Geometry bounds { get; set; }
        public Geometry resized { get; set; }
        public uint dpi { get; set; }
        public bool sizable { get; set; }
        public string borderAttribute { get; set; }
        public string backdrop { get; set; }
        public Dictionary<string, Dictionary<string, PixelLine>> edges { get; set; }
    }
    sealed class Backdrop : Form {
        protected override bool ShowWithoutActivation { get { return true; } }
    }
    delegate bool EnumWindow(IntPtr handle, IntPtr value);
    [DllImport("user32")] static extern bool EnumWindows(EnumWindow callback, IntPtr value);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder name, int capacity);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32")] static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32")] static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32")] static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32")] static extern int GetWindowLongW(IntPtr window, int index);
    [DllImport("user32")] static extern bool SetWindowPos(IntPtr window, IntPtr order, int x, int y, int width, int height, uint flags);
    [DllImport("user32")] static extern IntPtr GetAncestor(IntPtr window, uint flag);
    [DllImport("user32")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32")] static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] static extern bool GetCursorPos(out Point point);
    [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32")] static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
    [DllImport("dwmapi")] static extern int DwmFlush();
    [DllImport("dwmapi")] static extern int DwmGetWindowAttribute(IntPtr window, uint attribute, out Rect output, int size);
    [DllImport("dwmapi")] static extern int DwmGetWindowAttribute(IntPtr window, uint attribute, out uint output, int size);

    static IntPtr Find(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows(delegate(IntPtr window, IntPtr ignored) {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            var name = new StringBuilder(128);
            if (owner != pid || !IsWindowVisible(window)) return true;
            GetWindowText(window, name, name.Capacity);
            if (name.ToString() != "Lunima") return true;
            found = window;
            return false;
        }, IntPtr.Zero);
        if (found == IntPtr.Zero) throw new Exception("Could not find a visible Lunima window owned by the fixture process.");
        return found;
    }

    static Geometry GetBounds(IntPtr window) {
        Rect bounds, frame, client;
        var origin = new Point();
        if (!GetWindowRect(window, out bounds) || !GetClientRect(window, out client) || !ClientToScreen(window, ref origin))
            throw new Exception("Could not measure HWND geometry.");
        if (DwmGetWindowAttribute(window, 9, out frame, Marshal.SizeOf(typeof(Rect))) != 0)
            throw new Exception("Could not measure the DWM extended frame.");
        client.left += origin.x; client.right += origin.x;
        client.top += origin.y; client.bottom += origin.y;
        return new Geometry { window = bounds, visible = frame, client = client };
    }

    static IntPtr RootAt(int x, int y) {
        return GetAncestor(WindowFromPoint(new Point { x = x, y = y }), 2);
    }

    static string ColorString(int rgb) { return "#" + (rgb & 0xFFFFFF).ToString("X6"); }

    static Dictionary<string, PixelLine> Sample(Bitmap image, Rect client, Rectangle captured, string edge, Color backdrop) {
        var lines = new Dictionary<string, PixelLine>();
        bool vertical = edge != "bottom";
        int length = vertical ? client.bottom - client.top : client.right - client.left;
        int start = length / 4, end = length * 3 / 4;
        for (int offset = -8; offset <= 2; offset++) {
            var colors = new Dictionary<int, int>();
            int common = 0, frequency = 0, backdropPixels = 0;
            for (int i = start; i < end; i++) {
                int x = edge == "left" ? client.left + offset : edge == "right" ? client.right - 1 - offset : client.left + i;
                int y = vertical ? client.top + i : client.bottom - 1 - offset;
                int rgb = image.GetPixel(x - captured.Left, y - captured.Top).ToArgb();
                int count;
                colors.TryGetValue(rgb, out count);
                colors[rgb] = ++count;
                if (count > frequency) { common = rgb; frequency = count; }
                if (rgb == backdrop.ToArgb()) backdropPixels++;
            }
            lines.Add(offset.ToString(), new PixelLine { color = ColorString(common), backdropFraction = (double)backdropPixels / (end - start) });
        }
        return lines;
    }

    static void Activate(IntPtr window, IntPtr backdrop, Rect client) {
        SetWindowPos(window, new IntPtr(-1), 0, 0, 0, 0, 0x13);
        SetWindowPos(backdrop, window, 0, 0, 0, 0, 0x13);
        SetForegroundWindow(window);
        for (int i = 0; i < 20 && GetForegroundWindow() != window; i++) Thread.Sleep(25);
        if (GetForegroundWindow() == window) return;
        int x = (client.left + client.right) / 2, y = client.top + (client.bottom - client.top) / 3;
        if (RootAt(x, y) != window) throw new Exception(String.Format("The fixture window is obscured at {0},{1}: hit {2}, expected {3}, backdrop {4}.", x, y, RootAt(x, y), window, backdrop));
        SetCursorPos(x, y);
        mouse_event(2, 0, 0, 0, UIntPtr.Zero);
        mouse_event(4, 0, 0, 0, UIntPtr.Zero);
        for (int i = 0; i < 20 && GetForegroundWindow() != window; i++) Thread.Sleep(25);
        if (GetForegroundWindow() != window) throw new Exception("Could not activate the fixture window.");
    }

    static Geometry DragCorner(IntPtr window, Geometry original) {
        var client = original.client;
        // Some decorations put the resize hit target inside the WebView edge;
        // others provide an invisible strip just outside the client area.
        int[] offsets = { -1, 0, 2, 5, -3, -5 };
        foreach (int dy in offsets) {
            foreach (int dx in offsets) {
                int x = client.right + dx, y = client.bottom + dy;
                if (RootAt(x, y) != window) continue;
                SetCursorPos(x, y);
                Thread.Sleep(50);
                mouse_event(2, 0, 0, 0, UIntPtr.Zero);
                try {
                    for (int i = 1; i <= 8; i++) {
                        SetCursorPos(x - i * 7, y - i * 5);
                        Thread.Sleep(30);
                    }
                } finally { mouse_event(4, 0, 0, 0, UIntPtr.Zero); }
                Thread.Sleep(140);
                var next = GetBounds(window);
                bool widthChanged = Math.Abs((next.client.right - next.client.left) - (client.right - client.left)) >= 20;
                bool heightChanged = Math.Abs((next.client.bottom - next.client.top) - (client.bottom - client.top)) >= 16;
                if (widthChanged && heightChanged) return next;
                if (widthChanged || heightChanged) {
                    var bounds = original.window;
                    SetWindowPos(window, IntPtr.Zero, 0, 0, bounds.right - bounds.left, bounds.bottom - bounds.top, 0x16);
                    Thread.Sleep(140);
                }
            }
        }
        throw new Exception("A physical pointer drag at the bottom-right corner did not resize the HWND.");
    }

    public static Frame Probe(uint pid, string screenshot, bool resize) {
        IntPtr previousDpi = SetThreadDpiAwarenessContext(new IntPtr(-4));
        IntPtr window = Find(pid);
        Point cursor;
        GetCursorPos(out cursor);
        try {
            var bounds = GetBounds(window);
            var client = bounds.client;
            uint color;
            int hr = DwmGetWindowAttribute(window, 34, out color, sizeof(uint));
            Color backdropColor = Color.FromArgb(57, 71, 80);
            var report = new Frame { bounds = bounds, dpi = GetDpiForWindow(window), sizable = (GetWindowLongW(window, -16) & 0x40000) != 0,
                borderAttribute = hr == 0 ? "0x" + color.ToString("X8") : "unavailable (HRESULT 0x" + hr.ToString("X8") + ")",
                backdrop = ColorString(backdropColor.ToArgb()), edges = new Dictionary<string, Dictionary<string, PixelLine>>() };
            Rectangle capture = Rectangle.FromLTRB(Math.Min(client.left, bounds.visible.left) - 16, Math.Min(client.top, bounds.visible.top) - 16,
                Math.Max(client.right, bounds.visible.right) + 16, Math.Max(client.bottom, bounds.visible.bottom) + 16);
            using (var backdrop = new Backdrop()) {
                backdrop.FormBorderStyle = FormBorderStyle.None;
                backdrop.StartPosition = FormStartPosition.Manual;
                backdrop.ShowInTaskbar = false;
                backdrop.TopMost = true;
                backdrop.BackColor = backdropColor;
                backdrop.Bounds = capture;
                backdrop.Show();
                SetWindowPos(backdrop.Handle, new IntPtr(-1), capture.Left, capture.Top, capture.Width, capture.Height, 0x10);
                backdrop.Update();
                Activate(window, backdrop.Handle, client);
                Application.DoEvents();
                DwmFlush();
                Thread.Sleep(180);
                IntPtr topLeft = RootAt(capture.Left + 1, capture.Top + 1);
                IntPtr bottomRight = RootAt(capture.Right - 2, capture.Bottom - 2);
                IntPtr middle = RootAt((client.left + client.right) / 2, (client.top + client.bottom) / 2);
                if (topLeft != backdrop.Handle || bottomRight != backdrop.Handle || middle != window) {
                    Rect drawn;
                    GetWindowRect(backdrop.Handle, out drawn);
                    throw new Exception(String.Format("The fixture and backdrop must be unobscured. Capture {0}, backdrop {1},{2}–{3},{4}, hit {5}/{6}/{7}, expected {8}/{8}/{9}.",
                        capture, drawn.left, drawn.top, drawn.right, drawn.bottom, topLeft, bottomRight, middle, backdrop.Handle, window));
                }
                using (var image = new Bitmap(capture.Width, capture.Height, PixelFormat.Format24bppRgb)) {
                    using (var graphics = Graphics.FromImage(image))
                        graphics.CopyFromScreen(capture.Left, capture.Top, 0, 0, capture.Size);
                    foreach (var edge in new [] { "left", "right", "bottom" })
                        report.edges.Add(edge, Sample(image, client, capture, edge, backdropColor));
                    if (!String.IsNullOrEmpty(screenshot)) image.Save(screenshot, ImageFormat.Png);
                }
                if (resize) report.resized = DragCorner(window, bounds);
            }
            return report;
        } finally {
            SetCursorPos(cursor.x, cursor.y);
            SetWindowPos(window, new IntPtr(-2), 0, 0, 0, 0, 0x13);
            SetThreadDpiAwarenessContext(previousDpi);
        }
    }
}
'@
$testProcess = Get-Process -Id $ProcessId
if ($testProcess.ProcessName -ne 'lunima-desktop') { throw 'Expected a fixture desktop window.' }
$frame = [LunimaFrameTest]::Probe($ProcessId, $Screenshot, $Resize.IsPresent)
[ordered]@{ windows = [Environment]::OSVersion.Version.ToString(); frame = $frame } | ConvertTo-Json -Depth 9 -Compress
