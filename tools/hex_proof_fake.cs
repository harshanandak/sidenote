using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;

static class HexProofFake {
    [StructLayout(LayoutKind.Sequential)]
    struct Startup {
        public int Size;
        public IntPtr Reserved, Desktop, Title;
        public int X, Y, Width, Height, Columns, Rows, Fill, Flags;
        public short Show, ReservedLength;
        public IntPtr ReservedData, Input, Output, Error;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct ProcessInfo { public IntPtr Process, Thread; public uint Pid, Tid; }
    [DllImport("kernel32", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern bool CreateProcessW(string image, StringBuilder command, IntPtr processAttributes, IntPtr threadAttributes,
        bool inherit, uint flags, IntPtr environment, string directory, ref Startup startup, out ProcessInfo info);
    [DllImport("kernel32")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32")] static extern uint GetFileType(IntPtr handle);
    [DllImport("kernel32")] static extern IntPtr GetStdHandle(int handle);
    [DllImport("kernel32")] static extern IntPtr CreateJobObjectW(IntPtr attributes, IntPtr name);
    [DllImport("kernel32")] static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    static int StartExitChild(string image, uint flags) {
        var startup = new Startup { Size = Marshal.SizeOf(typeof(Startup)) };
        var command = new StringBuilder("\"" + image + "\" exit 0");
        ProcessInfo info;
        if (!CreateProcessW(image, command, IntPtr.Zero, IntPtr.Zero, false, flags | 0x08000000,
                IntPtr.Zero, null, ref startup, out info)) return Marshal.GetLastWin32Error();
        CloseHandle(info.Thread);
        CloseHandle(info.Process);
        return 0;
    }
    static int Main(string[] args) {
        var image = typeof(HexProofFake).Assembly.Location;
        switch (args[0]) {
            case "/VERYSILENT":
                string install = Path.Combine(Directory.GetParent(Environment.CurrentDirectory).FullName, "profile", "roaming", "hex");
                if (Array.IndexOf(args, "/DIR=" + install) < 0 || Directory.Exists(install)) return 95;
                Directory.CreateDirectory(install);
                var staged = Path.Combine(install, "staged");
                File.WriteAllText(staged, "fixture");
                File.Move(staged, Path.Combine(install, "installed"));
                goto case "inspect";
            case "inspect":
                var record = new JavaScriptSerializer().Serialize(new {
                    image, args, directory = Environment.CurrentDirectory,
                    environment = Environment.GetEnvironmentVariables(),
                    handles = new[] { GetFileType(GetStdHandle(-10)), GetFileType(GetStdHandle(-11)), GetFileType(GetStdHandle(-12)) },
                    inputEof = Console.OpenStandardInput().ReadByte() == -1
                });
                File.WriteAllText("inspect.json", record);
                return 0;
            case "sleep": Thread.Sleep(int.Parse(args[1])); return 0;
            case "exit": return int.Parse(args[1]);
            case "bad-utf8":
                Console.OpenStandardOutput().WriteByte(0xff);
                return 0;
            case "bom":
                Console.OpenStandardOutput().Write(new byte[] { 0xef, 0xbb, 0xbf }, 0, 3);
                return 0;
            case "stdout":
            case "stderr":
                int size = int.Parse(args[1]);
                var bytes = new byte[size];
                Encoding.ASCII.GetBytes("hex-proof-output-canary").CopyTo(bytes, 0);
                var stream = args[0] == "stdout" ? Console.OpenStandardOutput() : Console.OpenStandardError();
                if (args.Length == 2) {
                    stream.Write(bytes, 0, bytes.Length);
                    return 0;
                }
                stream.Write(bytes, 0, bytes.Length - 1);
                File.WriteAllText("at-cap", args[0]);
                stream.WriteByte(0x78);
                Thread.Sleep(60000);
                return 0;
            case "hold":
                if (!CloseHandle(GetStdHandle(args[1] == "stdout" ? -12 : -11))) return 96;
                File.WriteAllText("pipe-held", args[1]);
                Thread.Sleep(60000);
                return 0;
            case "pipe-held":
                using (var child = Process.Start(new ProcessStartInfo(image, "hold " + args[1]) {
                    UseShellExecute = false, RedirectStandardInput = true, CreateNoWindow = true })) {
                    while (!File.Exists("pipe-held") && !child.HasExited) Thread.Sleep(10);
                    return child.HasExited ? 96 : 0;
                }
            case "status":
                if (args.Length != 2 || args[1] != "--json") return 98;
                string mode = File.ReadAllText("status-mode");
                int attempt = File.Exists("attempts") ? int.Parse(File.ReadAllText("attempts")) + 1 : 1;
                File.WriteAllText("attempts", attempt.ToString());
                if (mode == "settle" && attempt == 1) {
                    Console.WriteLine("{\"status\":\"error\",\"code\":\"not-running\"}");
                    return 3;
                }
                if (mode == "malformed") Console.WriteLine("{\"model\":{\"preparing\":true}}");
                else if (mode == "always" || attempt <= (mode == "settle" ? 2 : 1))
                    Console.WriteLine("{\"model\":{\"preparing\":{\"progress\":50}}}");
                else {
                    if (mode == "late") Thread.Sleep(3500);
                    Console.WriteLine("{\"model\":{\"preparing\":null}}");
                }
                return 0;
            case "breakaway":
                return StartExitChild(image, 0) == 0 && StartExitChild(image, 0x01000000) == 5 ? 0 : 97;
            case "heartbeat":
                for (var clock = Stopwatch.StartNew(); clock.ElapsedMilliseconds < 65000; Thread.Sleep(50))
                    File.AppendAllText("heartbeat", ".");
                return 0;
            case "tree":
            case "nested":
                if (args[0] == "nested" && !AssignProcessToJobObject(CreateJobObjectW(IntPtr.Zero, IntPtr.Zero), Process.GetCurrentProcess().Handle))
                    return 99;
                using (Process.Start(new ProcessStartInfo(image, "heartbeat") { UseShellExecute = false, RedirectStandardInput = true, CreateNoWindow = true })) {
                    while (!File.Exists("heartbeat")) Thread.Sleep(10);
                    return args[0] == "tree" ? 1 : 0;
                }
            default: return 98;
        }
    }
}
