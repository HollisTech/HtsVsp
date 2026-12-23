# `hermes-onboard.exe` — the service wrapper the DUT harness depends on

One source file, one build command, no SDK. This replaces the 4 KB binary that
used to exist only on the guest, inside the baseline snapshot
(`sha256 9b3e86ed…f7b1e9`), with no source anywhere. Rebuild the VM and nothing
here is lost.

```cmd
scripts\dut-smoke\onboard\build-onboard.cmd
```

That runs the `csc.exe` that ships with Windows
(`%WINDIR%\Microsoft.NET\Framework64\v4.0.30319\csc.exe`, C# 5), writes
`hermes-onboard.exe` next to the source, and prints its SHA-256. No Visual
Studio, no SDK, no NuGet, nothing to install — it builds on `tryst` as it is.

**The printed hash is an identity, not a reproducibility check.** C# 5
`csc.exe` stamps a fresh MVID and timestamp, so rebuilding from identical
source gives identical byte length (11 776) and a *different* SHA-256
(`e36f1c23…`, `a3aabc4b…`, `2eece018…` observed from the same file). The
harness prints the hash of the binary it staged so a run can be tied to the
build it used; a mismatch between your rebuild and a hash in an old log is
expected, not tampering.

## What it does

```
sc.exe create hermes-smoke binPath= "C:\ProgramData\hermes-smoke\hermes-onboard.exe" hermes-smoke
sc.exe start  hermes-smoke
        │
        └─► hermes-onboard.exe  (NT AUTHORITY\SYSTEM, session 0)
              ├─ StartServiceCtrlDispatcher("hermes-smoke")   ← name passed on the command line
              ├─ reports SERVICE_RUNNING
              ├─ spawns: cmd.exe /c "<its own directory>\boot.cmd"
              │            └─► powershell -File <payload>.ps1  ->  <name>.log
              │                                                ->  <name>.exit (ExitCode=<n>)
              ├─ waits for boot.cmd to exit (default cap 3600 s, HERMES_ONBOARD_TIMEOUT_SEC)
              ├─ writes onboard.exit
              ├─ reports SERVICE_STOPPED
              └─ exits
```

Because the process leaves on its own:

* `sc stop` is never needed — that was 21 s of every run.
* a service can never be left **"marked for deletion"** (error 1072) behind a
  wrapper that is still alive, which used to wedge the next `sc create`.

The service name must be passed as the first argument (it is what
`StartServiceCtrlDispatcher` registers, and it has to equal the name the SCM
started). Without an argument it defaults to `hermes-onboard`, which is what the
old guest-side binary did.

## The exit-file protocol

The payload's completion is still signalled by **`<name>.exit`**, written by
`boot.cmd` and read by the harness — that protocol is unchanged, so anything
that reads it keeps working:

```
<name>.start   started <date> <time>          (boot.cmd, first line)
<name>.log     the payload's stdout/stderr    (boot.cmd redirect)
<name>.exit    ExitCode=<n>                   (boot.cmd, last line; n = failed checks)
```

The wrapper adds **`onboard.exit`** next to the binary, written after the child
has exited and before the service reports STOPPED:

```
ExitCode=0                  child exit code  (-1 killed, -2 no boot.cmd, -3 start failed)
Reason=payload-exit         payload-exit | stop-request | shutdown | timeout | boot-missing | start-failed
ElapsedSeconds=28.4         service start -> child exit
ChildPid=2384
```

It is the wrapper-side proof of what happened, and it is also the harness's
"safe to delete the service now" signal: the service is only guaranteed STOPPED
once this file exists. `onboard.log` holds the timestamped lifecycle next to it.

## Modes

| Invocation | Behaviour |
|---|---|
| `hermes-onboard.exe <serviceName>` | service mode, for `sc.exe create/start` |
| `hermes-onboard.exe` | service mode, service name `hermes-onboard` |
| `hermes-onboard.exe /console [dir]` | runs `<dir>\boot.cmd` in the foreground and returns its exit code |
| started from a console without `/console` | `StartServiceCtrlDispatcher` returns 1063, it falls back to console mode and says so in `onboard.log` |

The console mode exists so the wrapper can be exercised without the SCM at all:
`hermes-onboard.exe /console C:\ProgramData\hermes-smoke`.

## Traps this code exists to avoid

* **A `cmd.exe`-as-service wrapper does not work** — the SCM kills it with 1053.
  A process started by the SCM has to talk to the dispatcher.
* **`sc.exe create binPath= C:\path\x.exe` as a single argument** stores the
  value with a leading space, and every later start fails with
  **87 ERROR_INVALID_PARAMETER** (System log 7000, "The parameter is incorrect").
  `sc.exe` wants `binPath=` and the value as two argv items — see
  `docs/dut-runbook.md` F12.
* **`Process.Kill(bool)` is .NET 4.5+**, and the in-box C# 5 compiler targets the
  4.0 reference assemblies. A stop request therefore kills the tree with
  `taskkill /t /f`; a plain `Kill()` would leave the payload's `powershell`
  running as SYSTEM.
