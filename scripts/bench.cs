using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
using System.Text;
using System.Threading;

// What bench.ps1 needs from Windows. Written in C# 5, because Windows PowerShell compiles nothing newer.
public static class Bench {
    // ---- Time

    public static double Now() { return Stopwatch.GetTimestamp() * 1000.0 / Stopwatch.Frequency; }

    [StructLayout(LayoutKind.Sequential)] struct Throttling { public uint Version, Control, State; }
    [DllImport("winmm.dll")] static extern uint timeBeginPeriod(uint milliseconds);
    [DllImport("kernel32.dll")] static extern bool SetProcessInformation(IntPtr process, int kind, ref Throttling what, int bytes);
    [DllImport("kernel32.dll")] static extern uint SetThreadExecutionState(uint flags);

    // ---- The program that copies

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct Class {
        public uint Style; public IntPtr Proc; public int A, B; public IntPtr Instance, Icon, Cursor, Back; public string Menu, Name;
    }
    [StructLayout(LayoutKind.Sequential)] struct Msg { public IntPtr Window; public uint Message; public IntPtr W, L; public uint Time; public int X, Y; public uint Private; }
    delegate IntPtr Proc(IntPtr window, uint message, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern ushort RegisterClassW(ref Class c);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr CreateWindowExW(uint ex, string name, string title, uint style, int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr extra);
    [DllImport("user32.dll")] static extern IntPtr DefWindowProcW(IntPtr window, uint message, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] static extern bool PeekMessageW(out Msg m, IntPtr window, uint from, uint to, uint remove);
    [DllImport("user32.dll")] static extern IntPtr DispatchMessageW(ref Msg m);
    [DllImport("user32.dll")] static extern bool TranslateMessage(ref Msg m);
    [DllImport("user32.dll")] static extern uint MsgWaitForMultipleObjectsEx(uint count, IntPtr handles, uint wait, uint mask, uint flags);
    [DllImport("user32.dll")] static extern bool OpenClipboard(IntPtr owner);
    [DllImport("user32.dll")] static extern bool EmptyClipboard();
    [DllImport("user32.dll")] static extern bool CloseClipboard();
    [DllImport("user32.dll")] static extern IntPtr SetClipboardData(uint format, IntPtr memory);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern uint RegisterClipboardFormatW(string name);
    [DllImport("kernel32.dll")] static extern IntPtr GlobalAlloc(uint flags, UIntPtr bytes);
    [DllImport("kernel32.dll")] static extern IntPtr GlobalLock(IntPtr memory);
    [DllImport("kernel32.dll")] static extern bool GlobalUnlock(IntPtr memory);
    [DllImport("ole32.dll")] static extern int OleInitialize(IntPtr reserved);
    [DllImport("ole32.dll")] static extern int OleSetClipboard([MarshalAs(UnmanagedType.Interface)] IDataObject data);
    [DllImport("ole32.dll")] static extern int OleFlushClipboard();
    [DllImport("shell32.dll")] static extern int SHCreateStdEnumFmtEtc(uint count, FORMATETC[] formats, [MarshalAs(UnmanagedType.Interface)] out IEnumFORMATETC result);

    const uint Text = 13, Picture = 8;
    static readonly Proc proc = Handle;
    static IntPtr window;
    // The text that comes only 200 ms after a program has asked for it.
    static string late;
    static MethodInfo setText, setImage;

    static IntPtr Handle(IntPtr w, uint message, IntPtr wp, IntPtr lp) {
        if (message == 0x305 && late != null) { // WM_RENDERFORMAT
            Thread.Sleep(200);
            SetClipboardData((uint)wp, Memory(Wide(late)));
            return IntPtr.Zero;
        }
        return DefWindowProcW(w, message, wp, lp);
    }

    // The two methods of .NET that copy come from outside, so that this file needs no other library.
    public static void Start(MethodInfo text, MethodInfo image) {
        setText = text; setImage = image;
        timeBeginPeriod(1);
        // Windows 11 may otherwise lengthen the short sleeps of a program without a window in sight.
        var never = new Throttling { Version = 1, Control = 5, State = 0 };
        SetProcessInformation((IntPtr)(-1), 4, ref never, 12);
        // The screen stays on while this program runs.
        SetThreadExecutionState(0x80000003);
        OleInitialize(IntPtr.Zero);
        var c = new Class { Proc = Marshal.GetFunctionPointerForDelegate(proc), Name = "BenchOwner" };
        RegisterClassW(ref c);
        window = CreateWindowExW(0, "BenchOwner", null, 0, 0, 0, 0, 0, (IntPtr)(-3), IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
        if (window == IntPtr.Zero) throw new Exception("no window for the copies");
    }

    // Waits and answers messages, as a program does that has a window.
    public static void Pump(double milliseconds) {
        double until = Now() + milliseconds;
        while (true) {
            Msg m;
            while (PeekMessageW(out m, IntPtr.Zero, 0, 0, 1)) { TranslateMessage(ref m); DispatchMessageW(ref m); }
            double left = until - Now();
            if (left <= 0) return;
            MsgWaitForMultipleObjectsEx(0, IntPtr.Zero, (uint)Math.Max(1, left), 0x4FF, 4);
        }
    }

    static byte[] Wide(string text) { return Encoding.Unicode.GetBytes(text + "\0"); }

    // HTML as the clipboard wants it, with the places of its parts in front.
    public static byte[] Html(string text) {
        const string head = "Version:0.9\r\nStartHTML:{0:D10}\r\nEndHTML:{1:D10}\r\nStartFragment:{2:D10}\r\nEndFragment:{3:D10}\r\n";
        const string before = "<html><body><!--StartFragment-->", after = "<!--EndFragment--></body></html>";
        string part = "<b>" + text + "</b>";
        int start = string.Format(head, 0, 0, 0, 0).Length, first = start + before.Length, last = first + Encoding.UTF8.GetByteCount(part);
        return Encoding.UTF8.GetBytes(string.Format(head, start, last + after.Length, first, last) + before + part + after + "\0");
    }

    // A bitmap that looks roughly like a screenshot: flat blocks and a band of noise.
    public static byte[] Dib(Random random, int width, int height) {
        int stride = (width * 3 + 3) / 4 * 4;
        var dib = new byte[40 + stride * height];
        BitConverter.GetBytes(40).CopyTo(dib, 0); BitConverter.GetBytes(width).CopyTo(dib, 4); BitConverter.GetBytes(height).CopyTo(dib, 8);
        dib[12] = 1; dib[14] = 24;
        var row = new byte[stride];
        for (int top = 0; top < height; top += 20) {
            for (int left = 0; left < width; ) {
                int end = Math.Min(left + random.Next(8, 200), width);
                byte b = (byte)random.Next(256), g = (byte)random.Next(256), r = (byte)random.Next(256);
                for (; left < end; left++) { row[left * 3] = b; row[left * 3 + 1] = g; row[left * 3 + 2] = r; }
            }
            for (int y = top; y < Math.Min(top + 20, height); y++) Array.Copy(row, 0, dib, 40 + y * stride, stride);
        }
        var noise = new byte[stride * (height / 10)];
        random.NextBytes(noise);
        noise.CopyTo(dib, 40);
        return dib;
    }

    // The same picture as a file, from which .NET makes its own kind of bitmap.
    public static byte[] Bmp(byte[] dib) {
        var file = new byte[14 + dib.Length];
        file[0] = (byte)'B'; file[1] = (byte)'M'; file[10] = 54;
        BitConverter.GetBytes(file.Length).CopyTo(file, 2);
        dib.CopyTo(file, 14);
        return file;
    }

    static IntPtr Memory(byte[] data) {
        IntPtr memory = GlobalAlloc(2, (UIntPtr)(uint)data.Length);
        Marshal.Copy(data, 0, GlobalLock(memory), data.Length);
        GlobalUnlock(memory);
        return memory;
    }

    // A text as OLE programs give it.
    sealed class Data : IDataObject {
        readonly byte[] text;
        static readonly FORMATETC one = new FORMATETC { cfFormat = (short)Text, dwAspect = DVASPECT.DVASPECT_CONTENT, lindex = -1, tymed = TYMED.TYMED_HGLOBAL };
        public Data(string text) { this.text = Wide(text); }
        static void No(uint code) { Marshal.ThrowExceptionForHR(unchecked((int)code)); }
        public void GetData(ref FORMATETC format, out STGMEDIUM medium) {
            medium = new STGMEDIUM();
            if (format.cfFormat != (short)Text) No(0x80040064);
            medium.tymed = TYMED.TYMED_HGLOBAL;
            medium.unionmember = Memory(text);
        }
        public void GetDataHere(ref FORMATETC format, ref STGMEDIUM medium) { No(0x80004001); }
        public int QueryGetData(ref FORMATETC format) { return format.cfFormat == (short)Text ? 0 : unchecked((int)0x80040064); }
        public int GetCanonicalFormatEtc(ref FORMATETC format, out FORMATETC result) { result = format; return 0x00040130; }
        public void SetData(ref FORMATETC format, ref STGMEDIUM medium, bool release) { No(0x80004001); }
        public IEnumFORMATETC EnumFormatEtc(DATADIR direction) { IEnumFORMATETC all; SHCreateStdEnumFmtEtc(1, new[] { one }, out all); return all; }
        public int DAdvise(ref FORMATETC format, ADVF how, IAdviseSink sink, out int connection) { connection = 0; return unchecked((int)0x80040003); }
        public void DUnadvise(int connection) { No(0x80040003); }
        public int EnumDAdvise(out IEnumSTATDATA all) { all = null; return unchecked((int)0x80040003); }
    }
    static Data given;

    // How often a copy found the clipboard in use and had to try again a millisecond later.
    public static int Busy;
    static double began;

    static int Patiently(Func<int> once) {
        for (int i = 0; ; i++) {
            int code = once();
            if (code != unchecked((int)0x800401D0) || i == 1000) return code; // CLIPBRD_E_CANT_OPEN
            Busy++;
            Thread.Sleep(1);
        }
    }

    static void Open() {
        if (Patiently(() => OpenClipboard(window) ? 0 : unchecked((int)0x800401D0)) != 0) throw new Exception("the clipboard stayed in use");
    }

    static void Put(uint format, byte[] data, bool isFirst) {
        IntPtr memory = data == null ? IntPtr.Zero : Memory(data);
        if (isFirst) began = Now();
        Open();
        try {
            if (isFirst) EmptyClipboard();
            if (SetClipboardData(format, memory) == IntPtr.Zero && data != null) throw new Exception("the clipboard took nothing");
        } finally { CloseClipboard(); }
    }

    public static void Clear() {
        late = null;
        Open();
        EmptyClipboard();
        CloseClipboard();
    }

    static void Ole(string text, bool isPromise) {
        given = new Data(text);
        began = Now();
        int code = Patiently(() => OleSetClipboard(given));
        if (code == 0 && !isPromise) code = Patiently(OleFlushClipboard);
        if (code != 0) throw new Exception("OLE gave " + code.ToString("x8"));
    }

    static void Net(MethodInfo method, object what) {
        began = Now();
        try { method.Invoke(null, new[] { what }); } catch (TargetInvocationException e) { throw e.InnerException; }
    }

    static void Copy(string way, string text, string html, byte[] dib, object image, double gap) {
        late = null;
        switch (way) {
            case "net": Net(setText, text); break;
            case "plain": Put(Text, Wide(text), true); break;
            case "ole": Ole(text, false); break;
            case "promise": Ole(text, true); break;
            case "html-now":
            case "html-later":
                byte[] second = Html(html);
                uint format = RegisterClipboardFormatW("HTML Format");
                Put(Text, Wide(text), true);
                for (double until = Now() + gap; Now() < until; ) Thread.SpinWait(20);
                Put(format, second, false);
                break;
            case "late": late = text; Put(Text, null, true); break;
            case "net-picture": Net(setImage, image); break;
            case "plain-picture": Put(Picture, dib, true); break;
            default: throw new Exception("no way " + way);
        }
    }

    // ---- The history, with the SQLite of Windows and only ever for reading

    [DllImport("winsqlite3.dll")] static extern int sqlite3_open_v2(byte[] path, out IntPtr db, int flags, IntPtr vfs);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_prepare_v2(IntPtr db, byte[] sql, int bytes, out IntPtr statement, IntPtr tail);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_step(IntPtr statement);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_reset(IntPtr statement);
    [DllImport("winsqlite3.dll")] static extern IntPtr sqlite3_column_text(IntPtr statement, int column);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_column_int(IntPtr statement, int column);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_finalize(IntPtr statement);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_close(IntPtr db);

    static byte[] Utf8(string text) { return Encoding.UTF8.GetBytes(text + "\0"); }
    static string Read(IntPtr text) {
        if (text == IntPtr.Zero) return "";
        int length = 0;
        while (Marshal.ReadByte(text, length) != 0) length++;
        var bytes = new byte[length];
        Marshal.Copy(text, bytes, 0, length);
        return Encoding.UTF8.GetString(bytes);
    }

    sealed class History : IDisposable {
        IntPtr db, statement;
        public readonly bool IsOpen;
        public History(string path, string sql) {
            IsOpen = sqlite3_open_v2(Utf8(path), out db, 1, IntPtr.Zero) == 0 && sqlite3_prepare_v2(db, Utf8(sql), -1, out statement, IntPtr.Zero) == 0;
        }
        public bool Next() { return sqlite3_step(statement) == 100; }
        public void Again() { sqlite3_reset(statement); }
        public string Word() { return Read(sqlite3_column_text(statement, 0)); }
        public bool Is(int column) { return sqlite3_column_int(statement, column) != 0; }
        public void Dispose() { sqlite3_finalize(statement); sqlite3_close(db); }
    }

    // The first column of every row. Empty if the history cannot be read right now.
    public static string[] Query(string path, string sql) {
        var rows = new List<string>();
        using (var history = new History(path, sql)) {
            if (history.IsOpen) while (history.Next()) rows.Add(history.Word());
        }
        return rows.ToArray();
    }

    // Looks about once a millisecond whether a part of the copy is in the history, and whether all of it is.
    sealed class Watch {
        public double Part = -1, Whole = -1, FirstLook, LastLook;
        public int Looks, Unread;
        public volatile bool Stop, HasLooked;
        readonly Thread thread;
        public Watch(string path, string sql) {
            thread = new Thread(() => {
                History history = null;
                while (!Stop) {
                    // It may come only with the first clip.
                    if (history == null || !history.IsOpen) {
                        if (history != null) { history.Dispose(); Thread.Sleep(5); }
                        history = new History(path, sql);
                    }
                    bool canRead = history.IsOpen && history.Next();
                    double now = Now();
                    bool part = canRead && history.Is(0), whole = canRead && history.Is(1);
                    history.Again();
                    if (Looks++ == 0) FirstLook = now;
                    LastLook = now;
                    if (!canRead) Unread++;
                    if (part && Part < 0) Part = now;
                    if (whole) { Whole = now; break; }
                    HasLooked = true;
                    Thread.Sleep(1);
                }
                if (history != null) history.Dispose();
            }) { IsBackground = true };
            thread.Start();
        }
        public bool IsRunning { get { return thread.IsAlive; } }
        public void End() { Stop = true; thread.Join(); }
    }

    public sealed class Record {
        // Milliseconds from the start of the copy. Below zero: not within the time that was given.
        public double Part = -1, Whole = -1;
        // The time of `Now` at which the copy began.
        public double Began;
        public string Problem;
        public int Unread;
        // Between two looks, on average.
        public double Step;
    }

    // Copies once and waits for the history. `sql` gives one row: is a part there, is all of it there.
    // The clock starts before the first call for the clipboard, so no time can be below zero.
    public static Record Copied(string way, string text, string html, byte[] dib, object image, double gap, string path, string sql, double patience) {
        var record = new Record();
        var watch = new Watch(path, sql);
        while (watch.IsRunning && !watch.HasLooked) Thread.Sleep(1);
        try { Copy(way, text, html, dib, image, gap); } catch (Exception e) { record.Problem = e.Message; }
        double end = Now();
        while (watch.IsRunning && record.Problem == null) {
            // One second more for a part that is missing.
            double given = watch.Part < 0 ? end + patience : Math.Max(end, watch.Part) + Math.Min(patience, 1000);
            if (Now() > given) break;
            Pump(2);
        }
        watch.End();
        record.Unread = watch.Unread;
        record.Step = (watch.LastLook - watch.FirstLook) / Math.Max(1, watch.Looks - 1);
        if (watch.Part >= 0) record.Part = watch.Part - began;
        if (watch.Whole >= 0) record.Whole = watch.Whole - began;
        record.Began = began;
        return record;
    }

    // ---- The program that is measured. A job holds it and everything it starts, keeps the CPU time of
    // processes that have ended, and ends them all when this program ends, however that happens.

    [DllImport("kernel32.dll")] static extern IntPtr CreateJobObjectW(IntPtr attributes, IntPtr name);
    [DllImport("kernel32.dll")] static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    [DllImport("kernel32.dll")] static extern bool TerminateJobObject(IntPtr job, uint code);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32.dll")] static extern bool SetInformationJobObject(IntPtr job, int kind, byte[] from, int bytes);
    [DllImport("kernel32.dll")] static extern bool QueryInformationJobObject(IntPtr job, int kind, byte[] into, int bytes, IntPtr used);

    public static IntPtr NewJob(IntPtr process) {
        IntPtr job = CreateJobObjectW(IntPtr.Zero, IntPtr.Zero);
        var limits = new byte[144];
        limits[17] = 0x20; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if (!SetInformationJobObject(job, 9, limits, limits.Length) || !AssignProcessToJobObject(job, process)) {
            CloseHandle(job);
            throw new Exception("the program does not go into a job");
        }
        return job;
    }

    public static double JobCpuMilliseconds(IntPtr job) {
        var data = new byte[48];
        if (!QueryInformationJobObject(job, 1, data, data.Length, IntPtr.Zero)) throw new Exception("no job times");
        return (BitConverter.ToInt64(data, 0) + BitConverter.ToInt64(data, 8)) / 10000.0;
    }

    public static int[] JobProcesses(IntPtr job) {
        var data = new byte[8 + 8 * 512];
        if (!QueryInformationJobObject(job, 3, data, data.Length, IntPtr.Zero)) throw new Exception("no job processes");
        var ids = new int[BitConverter.ToInt32(data, 4)];
        for (int i = 0; i < ids.Length; i++) ids[i] = (int)BitConverter.ToInt64(data, 8 + 8 * i);
        return ids;
    }

    public static void EndJob(IntPtr job) { TerminateJobObject(job, 0); CloseHandle(job); }

    // ---- Its window

    [StructLayout(LayoutKind.Explicit, Size = 40)] struct Input {
        [FieldOffset(0)] public uint Type;
        [FieldOffset(8)] public ushort Key;
        [FieldOffset(12)] public uint Flags;
    }
    delegate bool EachWindow(IntPtr window, IntPtr state);
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] static extern uint SendInput(uint count, Input[] inputs, int size);
    [StructLayout(LayoutKind.Sequential)] struct Place { public int X, Y; }
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Place place);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
    [DllImport("user32.dll")] static extern bool EnumWindows(EachWindow each, IntPtr state);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr window, int attribute, out int value, int bytes);

    // Brings a window of this process to the front, with a click into it where Windows does not allow
    // it otherwise. `inside` is a part of that window at this place.
    public static bool ToFront(IntPtr window, IntPtr inside, int x, int y) {
        SetForegroundWindow(window);
        Pump(200);
        if (GetForegroundWindow() == window) return true;
        if (WindowFromPoint(new Place { X = x, Y = y }) != inside) return false;
        SetCursorPos(x, y);
        mouse_event(2, 0, 0, 0, UIntPtr.Zero);
        mouse_event(4, 0, 0, 0, UIntPtr.Zero);
        Pump(300);
        return GetForegroundWindow() == window;
    }

    // Presses the keys in order and lets them go in reverse.
    public static bool Press(int[] keys) {
        var inputs = new Input[keys.Length * 2];
        for (int i = 0; i < inputs.Length; i++) {
            bool up = i >= keys.Length;
            inputs[i].Type = 1;
            inputs[i].Key = (ushort)keys[up ? inputs.Length - 1 - i : i];
            inputs[i].Flags = up ? 2u : 0u;
        }
        return SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(Input))) == inputs.Length;
    }

    // Left, top, width and height of the window of some size that the job shows, or null.
    public static int[] Window(IntPtr job) {
        int[] processes = JobProcesses(job), found = null;
        EnumWindows((one, state) => {
            uint process;
            Rect r;
            int cloaked = 0;
            GetWindowThreadProcessId(one, out process);
            if (Array.IndexOf(processes, (int)process) >= 0 && IsWindowVisible(one) && GetWindowRect(one, out r) && r.Right - r.Left >= 100 && r.Bottom - r.Top >= 100) {
                DwmGetWindowAttribute(one, 14, out cloaked, 4);
                if (cloaked == 0) found = new[] { r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top };
            }
            return found == null;
        }, IntPtr.Zero);
        return found;
    }

    // Milliseconds from the keys until the job shows a window, or -1. A thread of its own looks for it:
    // this one has the window in front, and Windows holds it up while another comes there.
    public static double Open(IntPtr job, int[] keys, double patience) {
        double seen = -1, until = Now() + patience;
        var look = new Thread(() => {
            while (seen < 0 && Now() < until) {
                if (Window(job) != null) seen = Now();
                for (double next = Now() + 0.25; Now() < next; ) Thread.SpinWait(20);
            }
        });
        look.IsBackground = true;
        look.Start();
        Thread.Sleep(5);
        double began = Now();
        if (!Press(keys)) throw new Exception("the keys were not sent");
        while (look.IsAlive) Pump(1);
        return seen < 0 ? -1 : seen - began;
    }
}
