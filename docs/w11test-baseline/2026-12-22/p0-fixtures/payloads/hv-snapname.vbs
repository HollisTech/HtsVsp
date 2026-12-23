' hv-snapname.vbs -- rename a checkpoint through Msvm_VirtualSystemManagementService.ModifySystemSettings.
'
' Setting Msvm_VirtualSystemSettingData.ElementName and calling Put_ returns the object path
' (looks like success) but the checkpoint keeps its old name. The supported route is the
' management service: hand it the modified setting data as CIM XML in SystemSettings and wait
' for the job. Verified by listing the checkpoints again afterwards.
'
' usage: cscript.exe //nologo hv-snapname.vbs <snapshot-guid> <new name>
Option Explicit
Dim needle, newName, loc, v2, cols, o, svc, lo, hi, found
needle = ""
If WScript.Arguments.Count > 0 Then needle = LCase(WScript.Arguments(0))
newName = ""
If WScript.Arguments.Count > 1 Then newName = WScript.Arguments(1)
If needle = "" Or newName = "" Then
  WScript.Echo "usage: hv-snapname.vbs <snapshot-guid> <new name>"
  WScript.Quit 1
End If

Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2 = loc.ConnectServer(".", "root\virtualization\v2")

Set svc = Nothing
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemManagementService")
For Each o In cols
  Set svc = o
Next
If svc Is Nothing Then
  WScript.Echo "ERROR: no Msvm_VirtualSystemManagementService"
  WScript.Quit 1
End If

found = 0
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  If InStr(LCase(o.InstanceID), needle) > 0 Then
    found = found + 1
    WScript.Echo "target id=" & o.InstanceID & "  name='" & o.ElementName & "'"
    o.ElementName = newName
    Set lo = svc.Methods_("ModifySystemSettings").InParameters.SpawnInstance_()
    lo.SystemSettings = o.GetText_(1)
    Set hi = svc.ExecMethod_("ModifySystemSettings", lo)
    WScript.Echo "  ModifySystemSettings returned=" & hi.ReturnValue & " (0=done, 4096=job)"
    If hi.ReturnValue = 4096 Then
      WScript.Echo "  job: " & hi.Job
    End If
  End If
Next
If found = 0 Then
  WScript.Echo "ERROR: no Msvm_VirtualSystemSettingData matched '" & needle & "'"
  WScript.Quit 2
End If

WScript.Echo "--- names after the change"
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  If InStr(LCase(o.InstanceID), needle) > 0 Then
    WScript.Echo "  id=" & o.InstanceID & "  name='" & o.ElementName & "'"
  End If
Next
WScript.Quit 0
