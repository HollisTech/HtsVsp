' hv-mem.vbs -- dump Msvm_MemorySettingData properties for w11test (memory size + dynamic range)
Option Explicit
Dim loc, v2, cols, o, p, vmId
vmId = "82F38CD5-73F7-4B62-8A9A-361A35F438F0"
Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2 = loc.ConnectServer(".", "root\virtualization\v2")
Set cols = v2.ExecQuery("SELECT * FROM Msvm_MemorySettingData WHERE InstanceID LIKE 'Microsoft:" & vmId & "\\%'")
For Each o In cols
  WScript.Echo "instance: " & o.InstanceID
  For Each p In o.Properties_
    On Error Resume Next
    If Not IsNull(p.Value) Then
      If p.Name = "VirtualQuantity" Or p.Name = "Reservation" Or p.Name = "Limit" Or p.Name = "DynamicEnabled" _
         Or p.Name = "Minimum" Or p.Name = "Maximum" Or p.Name = "AllocationUnits" Or p.Name = "Weight" Or p.Name = "TargetMemoryBuffer" Then
        WScript.Echo "  " & p.Name & " = " & p.Value
      End If
    End If
    On Error Goto 0
  Next
Next
