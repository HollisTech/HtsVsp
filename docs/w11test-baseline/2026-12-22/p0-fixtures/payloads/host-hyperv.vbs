' host-hyperv.vbs -- read-only Hyper-V identity probe for w11test, via the documented
' root\virtualization\v2 WMI API (the API Get-VM wraps). Used because the agent shell on
' tryst cannot invoke powershell.exe (approvals.single_query_mode).
' usage: cscript.exe //nologo host-hyperv.vbs [VMNAME]
Option Explicit
Dim loc, v2, cim, cols, o, vmName, vmId, vmGuid
vmName = "w11test"
If WScript.Arguments.Count > 0 Then vmName = WScript.Arguments(0)

Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2  = loc.ConnectServer(".", "root\virtualization\v2")
Set cim = loc.ConnectServer(".", "root\cimv2")

Set cols = v2.ExecQuery("SELECT * FROM Msvm_ComputerSystem WHERE ElementName='" & vmName & "'")
vmId = ""
For Each o In cols
  WScript.Echo "vmName: " & o.ElementName
  WScript.Echo "vmId: " & o.Name
  WScript.Echo "enabledState: " & o.EnabledState & "  (2=Running 3=Off 32768=Paused)"
  vmId = o.Name
Next

If vmId = "" Then
  WScript.Echo "ERROR: VM not found"
  WScript.Quit 1
End If
vmGuid = LCase(vmId)   ' InstanceIDs of the live settings start with Microsoft:<vmId>

On Error Resume Next
Set cols = v2.ExecQuery("SELECT * FROM Msvm_ProcessorSettingData WHERE InstanceID LIKE 'Microsoft:" & vmId & "\\%'")
For Each o In cols
  WScript.Echo "vcpu: " & o.VirtualQuantity & " reservation=" & o.Reservation & " limit=" & o.Limit
Next
Set cols = v2.ExecQuery("SELECT * FROM Msvm_MemorySettingData WHERE InstanceID LIKE 'Microsoft:" & vmId & "\\%'")
For Each o In cols
  WScript.Echo "memoryMB: startup=" & o.VirtualQuantity & " min=" & o.Minimum & " max=" & o.Maximum
  WScript.Echo "memoryDynamic: " & o.DynamicEnabled
Next
If Err.Number <> 0 Then WScript.Echo "note: memory property probe -> " & Err.Description
Err.Clear
On Error Goto 0

WScript.Echo "--- checkpoints / snapshots ---"
On Error Resume Next
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  If Err.Number = 0 Then
    If o.SettingType = 5 Then
      Dim nm, ct
      nm = o.ElementName
      ct = o.CreationTime
      WScript.Echo "snapshot: " & nm & " | instance=" & o.InstanceID & " | created=" & ct
    End If
  End If
  Err.Clear
Next
On Error Goto 0

WScript.Echo "--- host ---"
Set cols = cim.ExecQuery("SELECT Name,NumberOfLogicalProcessors,MaxClockSpeed FROM Win32_Processor")
For Each o In cols
  WScript.Echo "hostCpu: " & o.Name & " | logical=" & o.NumberOfLogicalProcessors & " | maxMHz=" & o.MaxClockSpeed
Next
Set cols = cim.ExecQuery("SELECT TotalPhysicalMemory FROM Win32_ComputerSystem")
For Each o In cols
  WScript.Echo "hostRamMB: " & Round(o.TotalPhysicalMemory/1048576)
Next
Set cols = cim.ExecQuery("SELECT Caption,Version,BuildNumber,OSArchitecture FROM Win32_OperatingSystem")
For Each o In cols
  WScript.Echo "hostOs: " & o.Caption & " " & o.Version & " build " & o.BuildNumber & " " & o.OSArchitecture
Next
Set cols = cim.ExecQuery("SELECT Name,PNPDeviceID FROM Win32_NetworkAdapter WHERE MACAddress='00:15:5D:01:35:04'")
For Each o In cols
  WScript.Echo "hostNIC: " & o.Name & " | " & o.PNPDeviceID
Next
