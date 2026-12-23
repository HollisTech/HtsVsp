' hv-snaplist.vbs -- list every Msvm_VirtualSystemSettingData instance of w11test with the
' fields that identify a checkpoint on this host. Values are printed only for scalars:
' some properties are arrays and a raw .Value on them is a Type mismatch in VBScript.
'
' usage: cscript.exe //nologo hv-snaplist.vbs [rename <name>]
Option Explicit
Dim action, arg1, loc, v2, cols, o, vm, vmId, newest, newestTime
action = "list"
If WScript.Arguments.Count > 0 Then action = LCase(WScript.Arguments(0))
arg1 = ""
If WScript.Arguments.Count > 1 Then arg1 = WScript.Arguments(1)

Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2 = loc.ConnectServer(".", "root\virtualization\v2")

Set vm = Nothing
Set cols = v2.ExecQuery("SELECT * FROM Msvm_ComputerSystem WHERE ElementName='w11test'")
For Each o In cols
  Set vm = o
Next
If vm Is Nothing Then
  WScript.Echo "ERROR: VM w11test not found"
  WScript.Quit 1
End If
vmId = vm.Name
WScript.Echo "vm=" & vm.ElementName & " vmId=" & vmId & " state=" & vm.EnabledState

Set newest = Nothing
newestTime = ""
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  ' a checkpoint's InstanceID is "Microsoft:<vmId>\<snapshotId>"; the VM's own settings are
  ' "Microsoft:<vmId>" and the template lives under "Microsoft:Definition\..."
  If InStr(o.InstanceID, vmId) > 0 Then
    WScript.Echo "id=" & o.InstanceID & "  name=" & o.ElementName & "  created=" & o.CreationTime & _
                 "  autoSnapshots=" & o.AutomaticSnapshotsEnabled
    If o.CreationTime > newestTime Then
      newestTime = o.CreationTime
      Set newest = o
    End If
  End If
Next

If action = "rename" Then
  If arg1 = "" Then
    WScript.Echo "ERROR: rename needs a name"
    WScript.Quit 1
  End If
  If newest Is Nothing Then
    WScript.Echo "ERROR: no checkpoint found"
    WScript.Quit 2
  End If
  WScript.Echo "renaming newest (created " & newest.CreationTime & ", was '" & newest.ElementName & "') -> '" & arg1 & "'"
  newest.ElementName = arg1
  WScript.Echo "  put_ rc=" & newest.Put_(0)
End If
WScript.Quit 0
