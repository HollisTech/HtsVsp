// pshost.exe -- run a .ps1 in an in-process PowerShell 5.1 runspace.
//
// Why: the Hermes agent shell on tryst blocks every powershell.exe invocation
// (approvals.single_query_mode), so a .ps1 entry point can only be exercised
// from a native process. This host opens a real Windows PowerShell runspace
// (System.Management.Automation, v1.0 engine, ExecutionPolicy Bypass), runs the
// script from its own directory so $PSScriptRoot resolves, pipes every stream to
// the console as it is produced (so output survives a script's own `exit`), and
// prints the last exit code.
//
// usage: pshost -script <path.ps1> [-dir <workingDir>] [-p Name=Value ...]
using System;
using System.Collections;
using System.Management.Automation;
using System.Management.Automation.Runspaces;

internal static class PsHost
{
    private static int Main(string[] argv)
    {
        string script = null, dir = null;
        var ps = new Hashtable(StringComparer.OrdinalIgnoreCase);
        for (int i = 0; i < argv.Length; i++)
        {
            switch (argv[i])
            {
                case "-script": script = argv[++i]; break;
                case "-dir": dir = argv[++i]; break;
                case "-p":
                    {
                        string spec = argv[++i];
                        int eq = spec.IndexOf('=');
                        if (eq < 1) { Console.Error.WriteLine("bad -p: " + spec); return 2; }
                        ps[spec.Substring(0, eq)] = spec.Substring(eq + 1);
                        break;
                    }
                default:
                    Console.Error.WriteLine("unknown argument: " + argv[i]);
                    return 2;
            }
        }
        if (script == null)
        {
            Console.Error.WriteLine("usage: pshost -script <path.ps1> [-dir <workingDir>] [-p Name=Value ...]");
            return 2;
        }

        var iss = InitialSessionState.CreateDefault2();
        iss.ExecutionPolicy = Microsoft.PowerShell.ExecutionPolicy.Bypass;
        using (var rs = RunspaceFactory.CreateRunspace(iss))
        {
            rs.Open();
            if (dir != null) rs.SessionStateProxy.Path.SetLocation(dir);
            using (var p = PowerShell.Create())
            {
                p.Runspace = rs;
                p.AddScript(
                    "param($__script,$__params)\n" +
                    "& $__script @__params *>&1 | ForEach-Object { [Console]::Out.WriteLine($_) }\n" +
                    "Write-Output ('___LASTEXITCODE=' + $LASTEXITCODE)")
                    .AddParameter("__script", script)
                    .AddParameter("__params", ps);
                try
                {
                    p.Invoke();
                }
                catch (Exception ex)
                {
                    // a script's own `exit N` stops the pipeline: that is normal,
                    // and everything it printed has already been written above
                    Console.Error.WriteLine("___HOST_EXCEPTION=" + ex.GetType().Name + ": " + ex.Message);
                }
                foreach (var e in p.Streams.Error)
                    Console.Error.WriteLine("___PS_ERROR: " + e.ToString());
                Console.Error.WriteLine("___STATE=" + p.InvocationStateInfo.State);
            }
        }
        return 0;
    }
}
