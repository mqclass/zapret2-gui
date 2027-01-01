# Windows desktop integration test. No focus changes on the user's desktop.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$binary = (Resolve-Path -LiteralPath $Exe).Path
if (!(Test-Path -LiteralPath $binary -PathType Leaf)) { throw 'Expected a native Labs executable' }
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.ComponentModel;

public static class LabsWindowCheck {
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct Startup {
        public int size; public string reserved,desktop,title;
        public int x,y,width,height,cx,cy,attr,flags; public short show,pad;
        public IntPtr data,input,output,error;
    }
    [StructLayout(LayoutKind.Sequential)] struct Proc { public IntPtr process,thread; public int pid,tid; }
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int left,top,right,bottom; }
    delegate bool EnumProc(IntPtr hwnd,IntPtr l);
    [DllImport("user32", CharSet=CharSet.Unicode, SetLastError=true)] static extern IntPtr CreateDesktop(string name,string device,IntPtr devmode,int flags,int access,IntPtr attrs);
    [DllImport("user32")] static extern bool CloseDesktop(IntPtr desk);
    [DllImport("user32",SetLastError=true)] static extern bool SetThreadDesktop(IntPtr desk);
    [DllImport("user32",CharSet=CharSet.Unicode,SetLastError=true)] static extern IntPtr CreateWindowEx(int ex,string cls,string title,uint style,int x,int y,int width,int height,IntPtr parent,IntPtr menu,IntPtr instance,IntPtr data);
    [DllImport("user32")] static extern bool DestroyWindow(IntPtr h);
    [DllImport("user32")] static extern IntPtr GetWindow(IntPtr h,int direction);
    [DllImport("user32")] static extern bool EnumDesktopWindows(IntPtr desk,EnumProc callback,IntPtr l);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr hwnd,out int id);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32")] static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32")] static extern bool GetClientRect(IntPtr hwnd,out Rect rect);
    [DllImport("user32", CharSet=CharSet.Unicode, SetLastError=true)] static extern int GetWindowLong(IntPtr hwnd,int index);
    [DllImport("kernel32")] static extern void SetLastError(uint code);
    [DllImport("user32")] static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
    [DllImport("user32",SetLastError=true)] static extern bool PostMessage(IntPtr hwnd,uint msg,IntPtr wp,IntPtr lp);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd,StringBuilder buf,int len);
    [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)] static extern bool CreateProcess(string app,StringBuilder cmd,IntPtr pa,IntPtr ta,bool inherit,int flags,IntPtr env,string cwd,ref Startup info,out Proc proc);
    [DllImport("kernel32")] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32")] static extern bool GetExitCodeProcess(IntPtr process, out int code);
    [DllImport("kernel32")] static extern uint WaitForSingleObject(IntPtr process, uint timeout);
    [DllImport("kernel32")] static extern bool TerminateProcess(IntPtr process, uint code);

    static IntPtr Find(IntPtr desktop, Proc p, bool mini, bool pinned) {
        var watch = Stopwatch.StartNew();
        string observed = "none";
        IntPtr previous = IntPtr.Zero;
        while (watch.ElapsedMilliseconds < 6000) {
            if (WaitForSingleObject(p.process, 40) == 0) throw new Exception("Unexpected process exit");
            int count = 0;
            IntPtr found = IntPtr.Zero;
            EnumDesktopWindows(desktop, delegate(IntPtr h, IntPtr unused) {
                int pid; GetWindowThreadProcessId(h, out pid);
                if (pid != p.pid || !IsWindowVisible(h) || IsIconic(h)) return true;
                var title = new StringBuilder(256);
                GetWindowText(h, title, title.Capacity);
                if (!title.ToString().Contains("Labs")) return true;
                count++;
                Rect rect;
                if (!GetClientRect(h, out rect) || rect.bottom == 0) return true;
                double scale = GetDpiForWindow(h) / 96.0;
                bool small = Math.Abs(rect.right / scale - 396) < 2 && Math.Abs(rect.bottom / scale - 208) < 2;
                bool large = rect.right / scale >= 699 && rect.bottom / scale >= 439;
                SetLastError(0);
                int style = GetWindowLong(h, -20);
                int error = Marshal.GetLastWin32Error();
                if (style == 0 && error != 0) throw new Win32Exception(error);
                bool top = (style & 8) != 0; // WS_EX_TOPMOST
                observed = String.Format("{0}x{1} top={2} dpi={3} exStyle=0x{4:X} title={5}",rect.right,rect.bottom,top,scale,style,title);
                if ((mini ? small : large) && top == pinned) found = h;
                return true;
            }, IntPtr.Zero);
            if (count == 1 && found != IntPtr.Zero && found == previous) {
                Console.WriteLine("Window: "+observed);
                return found;
            }
            previous = found;
        }
        throw new Exception("Window state timeout: mini=" + mini + ", pinned=" + pinned + ", last=" + observed);
    }

    // Show an ordinary window on the isolated desktop. It must appear
    // behind a pinned mini window and in front of an unpinned one.
    static void CheckOrder(IntPtr desktop, IntPtr mini, bool pinned) {
        Exception error = null;
        var thread = new System.Threading.Thread(() => {
            IntPtr other = IntPtr.Zero;
            try {
                if (!SetThreadDesktop(desktop)) throw new Win32Exception();
                other = CreateWindowEx(0,"STATIC","Reference",0x10CF0000,40,40,400,240,
                    IntPtr.Zero,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero);
                if (other == IntPtr.Zero) throw new Win32Exception();
                var above = pinned ? mini : other;
                var below = pinned ? other : mini;
                for (int i = 0; i < 128 && below != IntPtr.Zero; ++i) {
                    below = GetWindow(below,3); // GW_HWNDPREV
                    if (below == above) return;
                }
                throw new Exception("Unexpected window order: pinned="+pinned);
            } catch (Exception e) { error = e; }
            finally { if (other != IntPtr.Zero) DestroyWindow(other); }
        });
        thread.Start();
        thread.Join();
        if (error != null) throw error;
    }

    static void Click(IntPtr h, int fromRight, int y) {
        Rect rect;
        if (!GetClientRect(h, out rect)) throw new Exception("Missing window");
        double scale = GetDpiForWindow(h) / 96.0;
        var point = new IntPtr(((int)Math.Round(y * scale) << 16) | (rect.right - (int)Math.Round(fromRight * scale)));
        // Only messages to the process started below. Never move the physical cursor.
        if (!PostMessage(h, 0x200, IntPtr.Zero, point) || !PostMessage(h, 0x201, new IntPtr(1), point) ||
            !PostMessage(h, 0x202, IntPtr.Zero, point)) throw new Win32Exception();
    }

    static void CheckSecondLaunch(string app, string args, ref Startup startup, IntPtr desktop, Proc first, IntPtr window, bool mini) {
        if (!PostMessage(window,0x112,new IntPtr(0xF020),IntPtr.Zero)) throw new Win32Exception(); // SC_MINIMIZE
        var watch = Stopwatch.StartNew();
        while (!IsIconic(window)) {
            if (watch.ElapsedMilliseconds > 5000 || WaitForSingleObject(first.process,30)==0)
                throw new Exception("The original window did not minimize");
        }
        Proc second;
        if (!CreateProcess(app,new StringBuilder(args),IntPtr.Zero,IntPtr.Zero,false,0,IntPtr.Zero,
            System.IO.Path.GetDirectoryName(app),ref startup,out second)) throw new Win32Exception();
        try {
            int code;
            if (WaitForSingleObject(second.process,5000)!=0 || !GetExitCodeProcess(second.process,out code) || code!=0)
                throw new Exception("Duplicate launch did not exit normally");
            if (Find(desktop,first,mini,false)!=window) throw new Exception("Original window was replaced");
        } finally {
            if (WaitForSingleObject(second.process,0)==258) {
                TerminateProcess(second.process,1);
                WaitForSingleObject(second.process,3000);
            }
            CloseHandle(second.thread);
            CloseHandle(second.process);
        }
    }

    static void CheckMissingTray(IntPtr window, Proc p, bool mini) {
        // Fresh desktops have no Explorer notification area. The window must
        // stay accessible and indicate the failure when the user tries to hide it.
        var before = new StringBuilder(256);
        GetWindowText(window,before,before.Capacity);
        Click(window,mini ? 162 : 89,mini ? 178 : 42);
        var watch = Stopwatch.StartNew();
        while (watch.ElapsedMilliseconds < 5000) {
            if (WaitForSingleObject(p.process,30)==0 || !IsWindowVisible(window))
                throw new Exception("Window lost without an available tray");
            var after = new StringBuilder(256);
            GetWindowText(window,after,after.Capacity);
            if (after.ToString().StartsWith(before.ToString()+" \u00b7 ",StringComparison.Ordinal)) return;
        }
        throw new Exception("No unavailable-tray feedback");
    }

    static void AwaitTitle(IntPtr window, Proc p, string expected) {
        var watch = Stopwatch.StartNew();
        var title = new StringBuilder(256);
        while (watch.ElapsedMilliseconds < 5000 && WaitForSingleObject(p.process,30)==258) {
            GetWindowText(window,title,title.Capacity);
            if (title.ToString().EndsWith(expected,StringComparison.Ordinal)) return;
        }
        throw new Exception("Expected " + expected + ", got " + title);
    }

    static void CheckDemoStop(IntPtr window, Proc p) {
        Rect rect;
        if (!GetClientRect(window, out rect)) throw new Win32Exception();
        int height = (int)Math.Round(rect.bottom * 96.0 / GetDpiForWindow(window));
        int row = height - (height < 540 ? 43 : 60);
        const string running = "\u0414\u0432\u0438\u0436\u043e\u043a \u0437\u0430\u043f\u0443\u0449\u0435\u043d";
        const string stopped = "\u0414\u0432\u0438\u0436\u043e\u043a \u043e\u0441\u0442\u0430\u043d\u043e\u0432\u043b\u0435\u043d";
        AwaitTitle(window,p,running);
        Click(window,320,row);
        AwaitTitle(window,p,"?");
        Click(window,320,row);
        AwaitTitle(window,p,running);
        Click(window,320,row);
        AwaitTitle(window,p,"?");
        Click(window,110,row);
        AwaitTitle(window,p,stopped);
        Click(window,110,row);
        AwaitTitle(window,p,running);
        Console.WriteLine("PASS: offline stop confirmation, cancel, confirm and reset");
    }

    public static void Test(string app, bool startSmall) {
        var s = new Startup {size=Marshal.SizeOf(typeof(Startup)),desktop="LabsTest"+Guid.NewGuid().ToString("N")};
        IntPtr d = CreateDesktop(s.desktop,null,IntPtr.Zero,0,0x1ff,IntPtr.Zero);
        if (d == IntPtr.Zero) throw new Win32Exception();
        IntPtr old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        var p = new Proc();
        try {
            var session = "\""+app+"\" --demo --demo-session="+Guid.NewGuid().ToString("N")+(startSmall ? "" : " --control");
            var args = new StringBuilder(session+(startSmall ? " --mini" : ""));
            if (!CreateProcess(app,args,IntPtr.Zero,IntPtr.Zero,false,0,IntPtr.Zero,System.IO.Path.GetDirectoryName(app),ref s,out p)) throw new Win32Exception();
            using (var runner = Process.GetProcessById(p.pid)) {
                runner.WaitForInputIdle(8000);
                IntPtr window = Find(d,p,startSmall,false);
                CheckSecondLaunch(app,session,ref s,d,p,window,startSmall);
                if (!startSmall) CheckDemoStop(window,p);
                CheckMissingTray(window,p,startSmall);
                if (!startSmall) {
                    Click(window,46,42);
                    window = Find(d,p,true,false);
                }
                Click(window,118,178);
                window = Find(d,p,true,true);
                CheckOrder(d,window,true);
                Click(window,118,178);
                window = Find(d,p,true,false);
                CheckOrder(d,window,false);
                Click(window,118,178);
                window = Find(d,p,true,true);
                Click(window,74,178);
                window = Find(d,p,true,true);
                Click(window,30,178);
                window = Find(d,p,false,false);
                if (startSmall) {
                    Click(window,46,42);
                    window = Find(d,p,true,false);
                }
                foreach (ProcessModule module in runner.Modules) {
                    if (module.ModuleName.IndexOf("webview",StringComparison.OrdinalIgnoreCase) >= 0) throw new Exception("Unexpected WebView module");
                }
                if (!PostMessage(window,0x10,IntPtr.Zero,IntPtr.Zero)) throw new Win32Exception();
                int code;
                if (WaitForSingleObject(p.process,5000)!=0 || !GetExitCodeProcess(p.process,out code) || code != 0) throw new Exception("Abnormal exit");
                Console.WriteLine("PASS: {0}, second launch, missing tray, pin/unpin/repin, restore, close, no WebView modules",startSmall ? "mini" : "dashboard");
            }
        } finally {
            if (p.process != IntPtr.Zero) {
                if (WaitForSingleObject(p.process,0)==258) {
                    TerminateProcess(p.process,1);
                    WaitForSingleObject(p.process,3000);
                }
                CloseHandle(p.process);
            }
            if (p.thread != IntPtr.Zero) CloseHandle(p.thread);
            if (old != IntPtr.Zero) SetThreadDpiAwarenessContext(old);
            CloseDesktop(d);
        }
    }
}
'@
[LabsWindowCheck]::Test($binary, $false)
[LabsWindowCheck]::Test($binary, $true)
