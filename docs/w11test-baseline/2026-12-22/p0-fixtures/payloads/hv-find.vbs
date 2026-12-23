' hv-find.vbs -- list Msvm_ShutdownComponent instances and their owning VM
Option Explicit
Dim loc, v2, cols, o
Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2 = loc.ConnectServer(".", "root\virtualization\v2")
Set cols = v2.ExecQuery("SELECT * FROM Msvm_ShutdownComponent")
For Each o In cols
  WScript.Echo "shutdownComponent: " & o.Path_.Path & " | systemName=" & o.SystemName & " | enabled=" & o.EnabledState
Next
Set cols = v2.ExecQuery("SELECT * FROM Msvm_ComputerSystem")
For Each o In cols
  WScript.Echo "cs: " & o.ElementName & " | " & o.Name & " | state=" & o.EnabledState
Next
