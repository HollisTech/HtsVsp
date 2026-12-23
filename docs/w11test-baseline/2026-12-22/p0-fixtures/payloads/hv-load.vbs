' hv-load.vbs -- read-only guest load/topology facts from the hypervisor (works when the
' guest's own RPC/SCM path is down). usage: cscript.exe //nologo hv-load.vbs [VMNAME]
Option Explicit
Dim vmName, loc, cim, cols, o
vmName = "w11test"
If WScript.Arguments.Count > 0 Then vmName = WScript.Arguments(0)
Set loc = CreateObject("WbemScripting.SWbemLocator")
Set cim = loc.ConnectServer(".", "root\cimv2")

On Error Resume Next
Set cols = cim.ExecQuery("SELECT Name,PercentGuestRunTime,PercentTotalRunTime,PercentHypervisorRunTime FROM Win32_PerfFormattedData_HvStats_HyperVHypervisorVirtualProcessor")
For Each o In cols
  If InStr(LCase(o.Name), LCase(vmName)) > 0 Then
    WScript.Echo "vproc: " & o.Name & " guestRun=" & o.PercentGuestRunTime & "% totalRun=" & o.PercentTotalRunTime & "% hypervisorRun=" & o.PercentHypervisorRunTime & "%"
  End If
Next
Set cols = cim.ExecQuery("SELECT Name,PercentGuestRunTime FROM Win32_PerfFormattedData_HvStats_HyperVHypervisorRootVirtualProcessor")
For Each o In cols
  WScript.Echo "root: " & o.Name & " guestRun=" & o.PercentGuestRunTime & "%"
Next
' per-process CPU for the VM worker process(es) on the host
Set cols = cim.ExecQuery("SELECT Name,IDProcess,PercentProcessorTime,WorkingSet FROM Win32_PerfFormattedData_PerfProc_Process WHERE Name='vmwp'")
For Each o In cols
  WScript.Echo "vmwp: pid=" & o.IDProcess & " cpu=" & o.PercentProcessorTime & "% wsMB=" & Round(o.WorkingSet/1048576)
Next
Set cols = cim.ExecQuery("SELECT Name,PercentProcessorTime FROM Win32_PerfFormattedData_PerfOS_Processor WHERE Name='_Total'")
For Each o In cols
  WScript.Echo "hostCpuTotal: " & o.PercentProcessorTime & "%"
Next
If Err.Number <> 0 Then WScript.Echo "ERROR: " & Err.Number & " " & Err.Description
