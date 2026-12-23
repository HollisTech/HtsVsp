// hermes-onboard.exe -- the one binary the unattended DUT harness depends on.
//
// It is started by the service control manager (sc.exe create/start), runs
// boot.cmd from ITS OWN DIRECTORY as NT AUTHORITY\SYSTEM in session 0, waits for
// that payload to finish, writes a completion marker, reports SERVICE_STOPPED
// and exits. Because the process leaves on its own, no `sc stop` is needed, and a
// service can never be left "marked for deletion" (error 1072) behind a live
// wrapper.
//
// Built by build-onboard.cmd with the in-box .NET Framework compiler
// (C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe) -- no SDK, no Visual
// Studio, no NuGet. Deliberately C# 5 only so that in-box compiler accepts it.
//
// Usage
//   hermes-onboard.exe                 service mode, service name "hermes-onboard"
//   hermes-onboard.exe <serviceName>   service mode; <serviceName> MUST equal the
//                                      name the SCM registered (binPath argument)
//   hermes-onboard.exe /console [dir]  run <dir>\boot.cmd in the foreground and
//                                      return its exit code (human test, no SCM)
//
// Files it produces in its own directory
//   onboard.log    timestamped lifecycle log (append)
//   onboard.exit   completion marker, written once the payload has finished:
//                     ExitCode=<n>        child exit code (-1 killed, -2 no boot.cmd, -3 start failed)
//                     Reason=<payload-exit|stop-request|shutdown|timeout|boot-missing|start-failed>
//                     ElapsedSeconds=<x.y> from service start to child exit
//                     ChildPid=<pid>
//   The payload's OWN <name>.exit (written by boot.cmd) stays the primary
//   completion signal for the harness; onboard.exit is the wrapper-side proof.
//
// Trusted input only: boot.cmd comes from the DUT staging share, which is the
// same share the payload itself arrives on.

using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;

namespace HermesOnboard
{
    internal static class Program
    {
        // ---- SCM constants -------------------------------------------------
        private const uint SERVICE_WIN32_OWN_PROCESS = 0x00000010;
        private const uint SERVICE_ACCEPT_STOP = 0x00000001;
        private const uint SERVICE_ACCEPT_SHUTDOWN = 0x00000004;

        private const uint SERVICE_CONTROL_STOP = 0x00000001;
        private const uint SERVICE_CONTROL_INTERROGATE = 0x00000004;
        private const uint SERVICE_CONTROL_SHUTDOWN = 0x00000005;

        private const uint STATE_STOPPED = 0x00000001;
        private const uint STATE_START_PENDING = 0x00000002;
        private const uint STATE_STOP_PENDING = 0x00000003;
        private const uint STATE_RUNNING = 0x00000004;

        private const int ERROR_FAILED_SERVICE_CONTROLLER_CONNECT = 1063;

        [StructLayout(LayoutKind.Sequential)]
        private struct SERVICE_STATUS
        {
            public uint dwServiceType;
            public uint dwCurrentState;
            public uint dwControlsAccepted;
            public uint dwWin32ExitCode;
            public uint dwServiceSpecificExitCode;
            public uint dwCheckPoint;
            public uint dwWaitHint;
        }

        private delegate void ServiceMainDelegate(uint argc, IntPtr argv);
        private delegate uint HandlerExDelegate(uint control, uint eventType, IntPtr eventData, IntPtr context);

        [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern bool StartServiceCtrlDispatcherW(IntPtr table);

        [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern IntPtr RegisterServiceCtrlHandlerExW(string name, HandlerExDelegate handler, IntPtr context);

        [DllImport("advapi32.dll", SetLastError = true)]
        private static extern bool SetServiceStatus(IntPtr handle, ref SERVICE_STATUS status);

        // ---- state ---------------------------------------------------------
        private static readonly string BaseDir = AppDomain.CurrentDomain.BaseDirectory;
        private static readonly string LogPath = Path.Combine(BaseDir, "onboard.log");
        private static readonly string MarkerPath = Path.Combine(BaseDir, "onboard.exit");

        // kept in static fields so the GC cannot collect them while the SCM
        // still holds raw function pointers to them
        private static ServiceMainDelegate serviceMainDelegate;
        private static HandlerExDelegate handlerDelegate;

        private static string serviceName = "hermes-onboard";
        private static IntPtr statusHandle = IntPtr.Zero;
        private static uint currentState = STATE_STOPPED;
        private static readonly ManualResetEvent StopSignal = new ManualResetEvent(false);
        private static volatile bool stopPending = false;
        private static Process child = null;
        private static DateTime startedAt = DateTime.UtcNow;

        private static int Main(string[] args)
        {
            Log("main entered: args=" + args.Length + " base=" + BaseDir + " user=" +
                Environment.UserDomainName + "\\" + Environment.UserName);
            bool console = false;
            string name = null;
            string dir = null;
            System.Collections.Generic.List<string> positional = new System.Collections.Generic.List<string>();

            for (int i = 0; i < args.Length; i++)
            {
                string a = args[i];
                if (Eq(a, "/console") || Eq(a, "-console")) { console = true; }
                else if (Eq(a, "/name") && i + 1 < args.Length) { name = args[++i]; }
                else { positional.Add(a); }
            }
            // in service mode the first positional is the SCM service name; in
            // console mode it is the directory holding boot.cmd
            if (console) { if (positional.Count > 0 && dir == null) { dir = positional[0]; } }
            else { if (positional.Count > 0 && name == null) { name = positional[0]; } }

            if (console) { return RunConsole(dir); }
            if (name != null && name.Length > 0) { serviceName = name; }

            serviceMainDelegate = new ServiceMainDelegate(ServiceMain);
            handlerDelegate = new HandlerExDelegate(HandleControl);

            IntPtr namePtr = Marshal.StringToHGlobalUni(serviceName);
            IntPtr table = Marshal.AllocHGlobal(IntPtr.Size * 4);   // two SERVICE_TABLE_ENTRYs
            Marshal.WriteIntPtr(table, 0, namePtr);
            Marshal.WriteIntPtr(table, IntPtr.Size, Marshal.GetFunctionPointerForDelegate(serviceMainDelegate));
            Marshal.WriteIntPtr(table, IntPtr.Size * 2, IntPtr.Zero);   // terminator entry
            Marshal.WriteIntPtr(table, IntPtr.Size * 3, IntPtr.Zero);

            bool ok = StartServiceCtrlDispatcherW(table);
            int err = Marshal.GetLastWin32Error();
            Marshal.FreeHGlobal(table);
            Marshal.FreeHGlobal(namePtr);

            if (ok) { return 0; }
            if (err == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT)
            {
                // not launched by the SCM: behave like a console tool instead of
                // dying silently, so the same exe can be tested by hand
                Log("not started by the service control manager (1063) -- running boot.cmd in the foreground");
                return RunConsole(dir);
            }
            Log("StartServiceCtrlDispatcher failed: " + err);
            return 1;
        }

        // ---- service mode --------------------------------------------------
        private static void ServiceMain(uint argc, IntPtr argv)
        {
            statusHandle = RegisterServiceCtrlHandlerExW(serviceName, handlerDelegate, IntPtr.Zero);
            if (statusHandle == IntPtr.Zero)
            {
                Log("RegisterServiceCtrlHandlerEx failed: " + Marshal.GetLastWin32Error());
                return;
            }

            startedAt = DateTime.UtcNow;
            Report(STATE_START_PENDING, SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN, 10000);

            string boot = Path.Combine(BaseDir, "boot.cmd");
            string reason = null;
            int code = 0;

            Log("service '" + serviceName + "' starting as " + Environment.UserDomainName + "\\" + Environment.UserName +
                " session=" + Process.GetCurrentProcess().SessionId + " base=" + BaseDir);

            if (!File.Exists(boot))
            {
                Log("boot.cmd not found: " + boot);
                reason = "boot-missing";
                code = -2;
            }
            else
            {
                try
                {
                    ProcessStartInfo psi = new ProcessStartInfo("cmd.exe");
                    // cmd.exe /c ""<path>"" -- the doubled outer quotes survive a
                    // path with spaces; cmd.exe is always present, unlike the
                    // .cmd file association ShellExecute would depend on
                    psi.Arguments = "/c \"\"" + boot + "\"\"";
                    psi.WorkingDirectory = BaseDir;
                    psi.UseShellExecute = false;
                    psi.CreateNoWindow = true;
                    child = Process.Start(psi);
                    Log("payload started: cmd.exe pid " + child.Id + " -> " + boot);
                }
                catch (Exception ex)
                {
                    Log("failed to start " + boot + ": " + ex.Message);
                    reason = "start-failed";
                    code = -3;
                }
            }

            if (child != null)
            {
                if (!stopPending) { Report(STATE_RUNNING, SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN, 0); }
                int timeoutSec = TimeoutSeconds();
                while (!HasExited())
                {
                    if (StopSignal.WaitOne(250))
                    {
                        reason = stopPending ? "stop-request" : "shutdown";
                        KillChild();
                        break;
                    }
                    if ((DateTime.UtcNow - startedAt).TotalSeconds > timeoutSec)
                    {
                        reason = "timeout";
                        Log("payload exceeded " + timeoutSec + " s -- killing it");
                        KillChild();
                        break;
                    }
                }
                try { child.WaitForExit(10000); } catch { }
                try { code = child.ExitCode; } catch { code = -1; }
                if (reason == null) { reason = "payload-exit"; }
                Log("payload finished: exit=" + code + " reason=" + reason);
            }

            WriteMarker(code, reason);
            Report(STATE_STOPPED, 0, 0);
            Log("stopped");
        }

        private static uint HandleControl(uint control, uint eventType, IntPtr eventData, IntPtr context)
        {
            switch (control)
            {
                case SERVICE_CONTROL_STOP:
                case SERVICE_CONTROL_SHUTDOWN:
                    stopPending = true;
                    Report(STATE_STOP_PENDING, 0, 30000);
                    Log("control " + control + " received");
                    StopSignal.Set();
                    return 0;
                case SERVICE_CONTROL_INTERROGATE:
                    Report(currentState, currentState == STATE_RUNNING ? (SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN) : 0, 0);
                    return 0;
                default:
                    return 0;
            }
        }

        // ---- console mode --------------------------------------------------
        private static int RunConsole(string dir)
        {
            string baseDir = string.IsNullOrEmpty(dir) ? BaseDir : dir;
            string boot = Path.Combine(baseDir, "boot.cmd");
            Console.WriteLine("hermes-onboard console mode: " + boot);
            if (!File.Exists(boot))
            {
                Console.WriteLine("MISSING boot.cmd");
                return 2;
            }
            ProcessStartInfo psi = new ProcessStartInfo("cmd.exe");
            psi.Arguments = "/c \"\"" + boot + "\"\"";
            psi.WorkingDirectory = baseDir;
            psi.UseShellExecute = false;
            psi.CreateNoWindow = false;
            using (Process p = Process.Start(psi))
            {
                p.WaitForExit();
                Console.WriteLine("boot.cmd exit=" + p.ExitCode);
                return p.ExitCode;
            }
        }

        // ---- helpers -------------------------------------------------------
        private static bool Eq(string a, string b) { return string.Equals(a, b, StringComparison.OrdinalIgnoreCase); }

        private static bool HasExited()
        {
            try { return child.HasExited; } catch { return true; }
        }

        private static void KillChild()
        {
            // Kill(bool entireProcessTree) is .NET 4.5+; the in-box C# 5 compiler
            // targets the 4.0 reference assemblies, so kill the tree with
            // taskkill instead -- otherwise cmd.exe dies and the powershell it
            // spawned keeps running as SYSTEM (seen on this DUT before).
            try
            {
                int pid = child.Id;
                ProcessStartInfo psi = new ProcessStartInfo("taskkill.exe", "/pid " + pid + " /t /f");
                psi.UseShellExecute = false;
                psi.CreateNoWindow = true;
                using (Process tk = Process.Start(psi)) { tk.WaitForExit(15000); }
            }
            catch { }
            try { child.Kill(); } catch { }
        }

        private static int TimeoutSeconds()
        {
            string s = Environment.GetEnvironmentVariable("HERMES_ONBOARD_TIMEOUT_SEC");
            int v;
            if (!string.IsNullOrEmpty(s) && int.TryParse(s, out v) && v > 0) { return v; }
            return 3600;
        }

        private static void Report(uint state, uint accepted, uint waitHint)
        {
            currentState = state;
            if (statusHandle == IntPtr.Zero) { return; }
            SERVICE_STATUS st = new SERVICE_STATUS();
            st.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
            st.dwCurrentState = state;
            st.dwControlsAccepted = accepted;
            st.dwWin32ExitCode = 0;
            st.dwServiceSpecificExitCode = 0;
            st.dwCheckPoint = 0;
            st.dwWaitHint = waitHint;
            SetServiceStatus(statusHandle, ref st);
        }

        private static void WriteMarker(int code, string reason)
        {
            double elapsed = Math.Round((DateTime.UtcNow - startedAt).TotalSeconds, 1);
            int pid = 0;
            try { pid = child == null ? 0 : child.Id; } catch { }
            string body =
                "ExitCode=" + code + Environment.NewLine +
                "Reason=" + (reason == null ? "unknown" : reason) + Environment.NewLine +
                "ElapsedSeconds=" + elapsed.ToString(System.Globalization.CultureInfo.InvariantCulture) + Environment.NewLine +
                "ChildPid=" + pid + Environment.NewLine;
            try
            {
                string tmp = MarkerPath + ".tmp";
                File.WriteAllText(tmp, body);
                if (File.Exists(MarkerPath)) { File.Delete(MarkerPath); }
                File.Move(tmp, MarkerPath);
            }
            catch (Exception ex) { Log("could not write " + MarkerPath + ": " + ex.Message); }
        }

        private static void Log(string message)
        {
            string line = DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss.fff") + "  " + message + Environment.NewLine;
            try { File.AppendAllText(LogPath, line); }
            catch
            {
                try { Console.Error.WriteLine(line); } catch { }
            }
        }
    }
}
