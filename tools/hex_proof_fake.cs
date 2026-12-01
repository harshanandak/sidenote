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
    static int StartExitChild(string image, uint flags, string args = "exit 0") {
        var startup = new Startup { Size = Marshal.SizeOf(typeof(Startup)) };
        var command = new StringBuilder("\"" + image + "\" " + args);
        ProcessInfo info;
        if (!CreateProcessW(image, command, IntPtr.Zero, IntPtr.Zero, false, flags | 0x08000000,
                IntPtr.Zero, null, ref startup, out info)) return Marshal.GetLastWin32Error();
        CloseHandle(info.Thread);
        CloseHandle(info.Process);
        return 0;
    }
    static void MarkWorkerPid(string path) {
        File.WriteAllText(path + ".tmp", Process.GetCurrentProcess().Id.ToString());
        File.Move(path + ".tmp", path);
    }
    static int Main(string[] args) {
        if (args[0] == "-C") {
            if (args.Length != 5 || args[2] != "rev-parse" || args[3] != "--verify" || args[4] != "HEAD") return 97;
            File.WriteAllText(Environment.GetEnvironmentVariable("HEX_ENTRY_FIXTURE_PID"), Process.GetCurrentProcess().Id.ToString());
            var mode = Environment.GetEnvironmentVariable("HEX_ENTRY_FIXTURE_CASE");
            if (mode == "checkout_malformed") {
                Console.WriteLine(Environment.GetEnvironmentVariable("GITHUB_SHA"));
                Console.WriteLine("unexpected extra line");
                return 0;
            }
            if (mode == "checkout_stdout") Console.Write(new string('x', 4097));
            if (mode == "checkout_stderr") Console.Error.Write(new string('x', 4097));
            Thread.Sleep(60000);
            return 0;
        }
        var image = typeof(HexProofFake).Assembly.Location;
        var scenario = Path.GetFullPath(Path.Combine("..", "..", "fake-scenario.json"));
        if (args[0] != "heartbeat" && File.Exists(scenario))
            return Pair(image, args, Path.GetDirectoryName(scenario), new JavaScriptSerializer().Deserialize<string>(File.ReadAllText(scenario)));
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
            case "stdout-utf8":
            case "stderr-utf8":
                int size = int.Parse(args[1]);
                var bytes = new byte[size];
                var prefix = Encoding.ASCII.GetBytes("hex-proof-output-canary");
                prefix.CopyTo(bytes, 0);
                bool utf8 = args[0].EndsWith("-utf8");
                if (utf8) {
                    for (int i = prefix.Length; i + 1 < size; i += 2) { bytes[i] = 0xc3; bytes[i+1] = 0xa9; }
                    if ((size - prefix.Length) % 2 != 0) bytes[size - 1] = 0x78;
                }
                var stream = args[0].StartsWith("stdout") ? Console.OpenStandardOutput() : Console.OpenStandardError();
                if (args.Length == 2) {
                    stream.Write(bytes, 0, bytes.Length);
                    return 0;
                }
                stream.Write(bytes, 0, bytes.Length - 1);
                File.WriteAllText("at-cap", args[0]);
                stream.WriteByte(utf8 ? bytes[size - 1] : (byte)0x78);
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
            case "worker-wait":
                if (args.Length == 2 && (GetFileType(GetStdHandle(-11)) != 3 || GetFileType(GetStdHandle(-12)) != 3)) return 96;
                MarkWorkerPid("worker-child-pid");
                Thread.Sleep(60000);
                return 0;
            case "worker-parent":
                MarkWorkerPid("worker-parent-pid");
                if (args[1] == "closed") {
                    if (StartExitChild(image, 0, "worker-wait") != 0) return 96;
                    while (!File.Exists("worker-child-pid")) Thread.Sleep(10);
                    return 0;
                }
                using (var child = Process.Start(new ProcessStartInfo(image, "worker-wait pipes") {
                    UseShellExecute = false, RedirectStandardInput = true, CreateNoWindow = true })) {
                    while (!File.Exists("worker-child-pid") && !child.HasExited) Thread.Sleep(10);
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

    static bool IsReadGuarded(string path) {
        try { using (File.Open(path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete)) {} }
        catch (IOException ex) { return (ex.HResult & 65535) == 32; }
        return false;
    }

    static int Pair(string image, string[] args, string root, string scenario) {
        var install = Environment.GetEnvironmentVariable("HEX_APPLICATION_SUPPORT_DIR");
        const string version = "0.0.0-dev-1782";
        var folder = Path.Combine(install, "versions", version);
        var pointer = Path.Combine(install, "current-version");
        var seedFile = Path.Combine(install, "models", "parakeet-unified-en-0.6b-Q8_0.gguf");
        bool seeded = scenario.StartsWith("seed_", StringComparison.Ordinal) || File.Exists(seedFile);
        bool console = Path.GetExtension(image) == ".com";
        if (console && args[0] == "status" && !File.Exists("stopped"))
            while (!File.Exists("resident")) Thread.Sleep(10);
        var call = new JavaScriptSerializer().Serialize(new { image, args, directory = Environment.CurrentDirectory,
            pid = Process.GetCurrentProcess().Id, ticks = DateTime.UtcNow.Ticks, profile = Environment.GetEnvironmentVariable("USERPROFILE"),
            updates = Environment.GetEnvironmentVariable("HEX_DISABLE_UPDATES") });
        File.AppendAllText("calls.jsonl", call + "\n");
        if (console) {
            var forwarded = args[0] == "settings" ? Array.ConvertAll(args, arg => "\"" + arg + "\"") : args;
            using (var child = Process.Start(new ProcessStartInfo(Path.Combine(folder, "hex.exe"), string.Join(" ", forwarded)) {
                UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true })) {
                child.StandardOutput.BaseStream.CopyTo(Console.OpenStandardOutput());
                child.WaitForExit();
                return child.ExitCode;
            }
        }
        switch (args[0]) {
            case "/VERYSILENT":
                if (Array.IndexOf(args, "/DIR=" + install) < 0 || Directory.Exists(install)) return 95;
                if (scenario == "install_exit") return 1;
                Directory.CreateDirectory(folder);
                bool swap = scenario == "binaries_swapped";
                File.Copy(Path.Combine(root, swap ? "hex.com" : "hex.exe"), Path.Combine(folder, "hex.exe"));
                File.Copy(Path.Combine(root, swap ? "hex.exe" : "hex.com"), Path.Combine(folder, "hex.com"));
                if (scenario == "seed_bad_image") File.AppendAllText(Path.Combine(folder, "hex.exe"), "x");
                if (scenario == "exe_tampered" || scenario == "console_tampered")
                    File.AppendAllText(Path.Combine(folder, scenario == "exe_tampered" ? "hex.exe" : "hex.com"), "x");
                if (scenario == "exe_digest" || scenario == "console_digest") {
                    var tampered = Path.Combine(folder, scenario == "exe_digest" ? "hex.exe" : "hex.com");
                    var imageBytes = File.ReadAllBytes(tampered);
                    imageBytes[imageBytes.Length - 1] ^= 1;
                    File.WriteAllBytes(tampered, imageBytes);
                }
                if (scenario != "pointer_missing") File.WriteAllText(pointer, scenario.StartsWith("pointer_") ?
                    (scenario == "pointer_crlf" ? version + "\r\n" : scenario == "pointer_no_lf" ? version : "other\n") : version + "\n");
                if (scenario == "extra_file") File.WriteAllText(Path.Combine(folder, "extra.dll"), "");
                if (scenario == "seed_collision") {
                    Directory.CreateDirectory(Path.GetDirectoryName(seedFile));
                    File.WriteAllText(seedFile, "existing model");
                }
                if (scenario == "install_stray") goto case "stray";
                return 0;
            case "settings":
                if (args.Length != 4 || args[1] != "apply" || args[3] != "--json" || File.Exists("first-pid")) return 96;
                if (!IsReadGuarded(args[2])) return 96;
                var patch = Encoding.UTF8.GetBytes(seeded
                    ? "{\"transcription.model\":\"parakeet_unified_en\",\"transcription.language\":\"en\",\"enable_on_launch\":false}"
                    : "{\"enable_on_launch\":false}");
                if (Convert.ToBase64String(File.ReadAllBytes(args[2])) != Convert.ToBase64String(patch)) return 94;
                if ((scenario == "seed_settings_stray" || scenario == "settings_stray") && StartExitChild(image, 0, "heartbeat") != 0) return 96;
                File.WriteAllText("listener-off", "");
                var replyVersion = scenario == "seed_settings_bad" ? 7 : 6;
                Console.WriteLine("{\"version\":" + replyVersion + ",\"status\":\"done\",\"message\":\"fixture\",\"changed\":true}");
                return 0;
            case "app":
                if (seeded) {
                    if (!File.Exists("listener-off") || File.ReadAllText(seedFile) != "pinned model" || !IsReadGuarded(seedFile)) return 96;
                    if (File.Exists("first-pid")) File.WriteAllText("seed-relaunch", "");
                    File.AppendAllText("seed-guards", ".");
                }
                int denied = 0;
                foreach (var file in new[] { pointer, Path.Combine(folder, "hex.com"), Path.Combine(folder, "hex.exe") }) {
                    try { using (File.Open(file, FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete)) {} }
                    catch (IOException ex) { if ((ex.HResult & 65535) != 32) throw; denied++; }
                }
                File.WriteAllText("guards", denied.ToString());
                string pid = Process.GetCurrentProcess().Id.ToString();
                if (File.Exists("first-pid")) File.WriteAllText("relaunch", "");
                if (scenario == "relaunch_pid" && File.Exists("first-pid")) pid = File.ReadAllText("first-pid");
                File.WriteAllText("first-pid", pid);
                File.WriteAllText("resident", "");
                while (!File.Exists("quit")) Thread.Sleep(10);
                File.Delete("quit");
                File.Move("resident", "stopped");
                if (scenario == "stray_after_quit") goto case "stray";
                return scenario == "resident_exit" ? 1 : 0;
            case "stray":
                using (Process.Start(new ProcessStartInfo(image, "heartbeat") { UseShellExecute = false, CreateNoWindow = true })) return 0;
            case "quit":
                if (scenario == "seed_success" && File.Exists("seed-relaunch") && IsReadGuarded(seedFile))
                    File.WriteAllText("seed-final-quit-guard", ".");
                Console.Error.WriteLine("hex-proof-output-canary");
                Console.WriteLine(scenario == "quit_reply" ? "{" : "{\"status\":\"done\"}");
                // The resident may delete the marker as soon as it appears.
                File.WriteAllText("quit.tmp", "");
                File.Move("quit.tmp", "quit");
                return 0;
            case "status":
                if (File.Exists("stopped")) {
                    File.Delete("stopped");
                    if (scenario == "not_stopped") { Console.WriteLine("{}"); return 0; }
                    Console.WriteLine("{\"status\":\"error\",\"code\":\"not-running\"}"); return 3;
                }
                if (scenario == "late_ready") Thread.Sleep(4000);
                if (scenario == "status_failed") {
                    Console.WriteLine("hex-proof-output-canary");
                    Console.Error.WriteLine("hex-proof-path-canary");
                    return 7;
                }
                if (scenario == "status_oversize") { Console.Write(new string('x', (1 << 20) + 1)); Thread.Sleep(60000); }
                if (scenario.StartsWith("startup_", StringComparison.Ordinal)) {
                    File.AppendAllText("startup-polls", ".");
                    if (scenario != "startup_recovers" || new FileInfo("startup-polls").Length <= 2) {
                        const string pathCanary = @"C:\hex-proof-path-canary\startup";
                        var code = "not-ready";
                        switch (scenario) {
                            case "startup_transport": code = "transport"; break;
                            case "startup_mismatch": code = "version-mismatch"; break;
                            case "startup_unknown": code = pathCanary; break;
                            case "startup_nul": code = "not-ready\0"; break;
                        }
                        var reply = new JavaScriptSerializer().Serialize(new {
                            version = scenario == "startup_wrong_protocol" ? 7 : 6,
                            status = scenario == "startup_wrong_status" ? "status" : "error", code,
                            message = scenario == "startup_wrong_message" ? (object)7 : pathCanary
                        });
                        Console.WriteLine(scenario == "startup_json" ? pathCanary : reply);
                        if (scenario == "startup_multiple_json") Console.WriteLine("{}");
                        return scenario == "startup_wrong_exit" ? 7 : 1;
                    }
                }
                string capture = "idle";
                bool capturePreparing = false;
                bool relaunched = File.Exists("relaunch");
                if (scenario.StartsWith("capture_", StringComparison.Ordinal) && (scenario != "capture_relaunch_expires" || relaunched)) {
                    File.AppendAllText("capture-polls", ".");
                    capture = "unknown";
                    switch (scenario) {
                        case "capture_recovers":
                            long polls = new FileInfo("capture-polls").Length;
                            if (polls > 2) capture = "idle";
                            capturePreparing = polls == 4;
                            break;
                        case "capture_expires": capturePreparing = true; break;
                        case "capture_recording": capture = "recording"; break;
                        case "capture_unknown_then_recording":
                            if (new FileInfo("capture-polls").Length > 1) capture = "recording";
                            break;
                        case "capture_transcribing": capture = "transcribing"; break;
                        case "capture_unlisted": capture = "unknown\\u0000"; break;
                    }
                }
                string preparing = scenario == "ready_timeout" ? "\"parakeet_v2\"" : scenario == "malformed_preparing" ? "true" : "null";
                string model = scenario == "composed_success" && relaunched ? "parakeet_v2" : "parakeet_v3";
                string selection = "";
                if (seeded) {
                    bool wrong = scenario == "seed_wrong_model" || (scenario == "seed_wrong_relaunch" && File.Exists("seed-relaunch"));
                    model = wrong ? "parakeet_v3" : "parakeet_unified_en";
                    bool pending = scenario == "seed_bytes_preparing" || scenario == "seed_bytes_exact" || scenario == "ready_timeout";
                    bool rejectStatus = scenario == "seed_status_error" || scenario == "seed_status_uninstalled";
                    bool later = rejectStatus && File.Exists("seed-status-preparing");
                    if (rejectStatus && !later) {
                        File.WriteAllText("seed-status-preparing", ".");
                        pending = true;
                    }
                    if (pending || capturePreparing) preparing = "\"parakeet_unified_en\"";
                    var seedBytes = scenario == "seed_bytes_preparing" ? "18446744073709551615" :
                        new FileInfo(seedFile).Length.ToString(System.Globalization.CultureInfo.InvariantCulture);
                    var installed = later && scenario == "seed_status_uninstalled" ? "false" : "true";
                    var error = (later && scenario == "seed_status_error") || scenario == "capture_model_error"
                        ? new JavaScriptSerializer().Serialize(@"C:\hex-proof-path-canary\seed.gguf: hex-proof-output-canary") : "null";
                    selection = ",\"language\":\"en\",\"installed\":" + installed + ",\"error\":" + error + ",\"downloaded_bytes\":" + seedBytes;
                }
                bool listener = !File.Exists("listener-off");
                if (scenario == "prepare_listener_running" || (scenario == "prepare_listener_running_relaunch" && relaunched)) listener = true;
                if (scenario == "full_listener_off" || (scenario == "full_listener_off_relaunch" && relaunched)) listener = false;
                bool wrongPid = scenario == "status_pid" || scenario == "capture_pid";
                Console.WriteLine("{\"version\":6,\"status\":\"status\",\"app_version\":\"" + version +
                    "\",\"pid\":" + (wrongPid ? "-1" : File.ReadAllText("first-pid")) +
                    ",\"meeting\":{\"state\":\"idle\"},\"capture\":{\"state\":\"" + capture + "\"},\"listener\":{\"running\":" +
                    (listener ? "true" : "false") + "}," +
                    "\"model\":{\"id\":\"" + model + "\",\"preparing\":" + preparing + selection + "}}");
                return 0;
            default:
                if (args.Length != 3 || !File.Exists(args[0]) || !File.Exists(args[1]) || !File.Exists(args[2])) return 94;
                Console.WriteLine("{\"status\":\"passed\",\"capture\":true,\"stop\":true,\"transcript\":true,\"reconciliation\":true,\"listener\":" +
                    (scenario == "probe_failed" ? "\"true\"" : "true") + "}");
                return scenario == "probe_exit" ? 1 : 0;
        }
    }
}
