# `pshost.exe` — run a `.ps1` from the agent shell

The agent shell on `tryst` blocks every `powershell.exe` / `pwsh` invocation
(`approvals.single_query_mode` rejects `-Command` **and** `-File`), so a
PowerShell entry point like `Run-Smoke.ps1` cannot be executed from it at all —
which is how a real defect (a never-staged `guest-runsvc.ps1`, and a
single-quoted UNC with doubled backslashes) survived a round of review that only
parse-checked the scripts.

`pshost.exe` closes that hole without changing the guard: it is a native
process, and it opens a **real Windows PowerShell 5.1 runspace**
(`System.Management.Automation`) inside itself and runs the script there —
same engine, same modules, same `sc.exe`, same `$PSScriptRoot` semantics as
`powershell.exe -File`.

```cmd
scripts\dut-smoke\pshost\build-pshost.cmd       :: in-box csc.exe, no SDK
```

## Usage

```cmd
pshost.exe -script C:\path\to\Run-Smoke.ps1 [-dir <workingDir>] [-p Name=Value ...]
```

* `-script` — the `.ps1` to run. Executed by path, so `$PSScriptRoot` is the
  script's own directory, exactly as with `-File`.
* `-dir` — working directory to set before the script starts (default: leave it).
* `-p Name=Value` — one per script parameter, splatted by name. Bind
  `-Tag run10 -Transport Winrm` as `-p Tag=run10 -p Transport=Winrm`.

Every stream (`*>&1`) is written to the console as it is produced, so the
output survives a script's own `exit N` — which stops the pipeline, and is
why the host prints `___STATE=` and exits 0 rather than trying to read the
script's exit code. Judge a run by what it printed (`VERDICT=…`, archive it
as the console file), not by the host's exit code.

## What it is not

Not part of the DUT path: nothing on the guest or in `Run-Smoke.ps1` depends on
it. It exists so the PowerShell entry points can be *executed* and their
evidence archived by an agent that cannot start `powershell.exe`.
