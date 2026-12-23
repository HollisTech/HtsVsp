' hv-snapset.vbs -- list every Msvm_ComputerSystem (VMs *and* checkpoints) and rename the
' checkpoint whose InstanceID contains the given GUID.
'
' Why: hv-vmctl.vbs creates the standard checkpoint through
' Msvm_VirtualSystemSnapshotService.CreateSnapshot (which works: job completed, a .VMRS
' memory image appears under D:\HYPER-V\Virtual Machines\Snapshots\<guid>) but its rename
' step dies on this host -- WQL on Msvm_VirtualSystemSettingData.SettingType is rejected
' (0x80041017) and the property is not even readable on the instances returned here. The
' snapshot GUID is therefore taken from the snapshot store on disk and matched as a
' substring, which needs no schema assumptions.
'
' usage: cscript.exe //nologo hv-snapset.vbs list
'        cscript.exe //nologo hv-snapset.vbs rename <guid-substring> <new name>
Option Explicit
Dim action, needle, newName, loc, v2, cols, o, n
action = "list"
If WScript.Arguments.Count > 0 Then action = LCase(WScript.Arguments(0))
needle = ""
If WScript.Arguments.Count > 1 Then needle = LCase(WScript.Arguments(1))
newName = ""
If WScript.Arguments.Count > 2 Then newName = WScript.Arguments(2)

Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2 = loc.ConnectServer(".", "root\virtualization\v2")

WScript.Echo "--- Msvm_ComputerSystem objects"
Set cols = v2.ExecQuery("SELECT * FROM Msvm_ComputerSystem")
For Each o In cols
  WScript.Echo "  caption='" & o.Caption & "'  name=" & o.Name & "  elementName='" & o.ElementName & _
               "'  state=" & o.EnabledState & "  lastStateChange=" & o.TimeOfLastStateChange
Next

WScript.Echo "--- Msvm_VirtualSystemSettingData objects"
n = 0
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  n = n + 1
  WScript.Echo "  id=" & o.InstanceID & "  name='" & o.ElementName & "'  created=" & o.CreationTime
Next
WScript.Echo "  (" & n & " instances)"

If action = "rename" Then
  If needle = "" Or newName = "" Then
    WScript.Echo "ERROR: rename needs <guid-substring> <new name>"
    WScript.Quit 1
  End If
  Dim hits
  hits = 0
  Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
  For Each o In cols
    If InStr(LCase(o.InstanceID), needle) > 0 Then
      hits = hits + 1
      WScript.Echo "match id=" & o.InstanceID & "  was '" & o.ElementName & "'"
      o.ElementName = newName
      WScript.Echo "  put_ rc=" & o.Put_(0)
    End If
  Next
  If hits = 0 Then
    WScript.Echo "ERROR: no Msvm_VirtualSystemSettingData matched '" & needle & "'"
    WScript.Quit 2
  End If
End If
WScript.Quit 0
