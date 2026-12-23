' hv-snaprename.vbs -- list the checkpoints of w11test, or rename the newest one.
'
' Exists because hv-vmctl.vbs checkpoint creates and renames in one step, and its rename
' half failed after the snapshot job completed (0x80041017: WQL on SettingType is rejected
' on this host). This tool only renames, so a checkpoint that already exists can be named
' without creating a second one.
'
' usage: cscript.exe //nologo hv-snaprename.vbs list
'        cscript.exe //nologo hv-snaprename.vbs newest <name>
Option Explicit
Dim action, arg1, loc, v2, cols, o, vm, newest, newestTime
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

Set newest = Nothing
newestTime = ""
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  If o.SettingType = 5 Then
    WScript.Echo "checkpoint " & o.ElementName & "  instance=" & o.InstanceID & "  created=" & o.CreationTime
    If o.CreationTime > newestTime Then
      newestTime = o.CreationTime
      Set newest = o
    End If
  End If
Next

If action = "newest" Then
  If arg1 = "" Then
    WScript.Echo "ERROR: newest needs a name"
    WScript.Quit 1
  End If
  If newest Is Nothing Then
    WScript.Echo "ERROR: no checkpoint found"
    WScript.Quit 2
  End If
  WScript.Echo "renaming newest (" & newest.CreationTime & ", was '" & newest.ElementName & "') -> '" & arg1 & "'"
  newest.ElementName = arg1
  WScript.Echo "  put_ rc=" & newest.Put_(0)
End If
WScript.Quit 0
