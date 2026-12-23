' hv-snapprobe.vbs -- what do Msvm_VirtualSystemSettingData instances actually expose here?
Option Explicit
Dim loc, v2, cols, o, p, n
Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2 = loc.ConnectServer(".", "root\virtualization\v2")
n = 0
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  n = n + 1
  WScript.Echo "--- instance " & n & " class=" & o.Path_.Class & " instanceID=" & o.InstanceID
  WScript.Echo "    ElementName=" & o.ElementName
  WScript.Echo "    props:"
  For Each p In o.Properties_
    WScript.Echo "      " & p.Name & " = " & o.Properties_(p.Name).Value
  Next
  If n >= 3 Then Exit For
Next
WScript.Echo "total instances scanned: " & n
