' hv-vssd-props.vbs -- enumerate Msvm_VirtualSystemSettingData properties for the live w11test config
Option Explicit
Dim loc, v2, cols, o, p, n
Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2 = loc.ConnectServer(".", "root\virtualization\v2")
n = 0
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  n = n + 1
  On Error Resume Next
  WScript.Echo "[" & n & "] " & o.InstanceID & "  name=" & o.ElementName & "  type=" & o.SettingType & "  version=" & o.Version & "  subtype=" & o.VirtualSystemSubType
  If Err.Number <> 0 Then WScript.Echo "    (some property unavailable: " & Err.Description & ")"
  Err.Clear
  On Error Goto 0
Next
