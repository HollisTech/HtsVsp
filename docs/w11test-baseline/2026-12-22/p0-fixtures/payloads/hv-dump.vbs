' hv-dump.vbs -- list Hyper-V v2 setting-data objects so the identity probe can match them
Option Explicit
Dim loc, v2, cols, o
Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2 = loc.ConnectServer(".", "root\virtualization\v2")
WScript.Echo "--- Msvm_ProcessorSettingData ---"
Set cols = v2.ExecQuery("SELECT * FROM Msvm_ProcessorSettingData")
For Each o In cols
  WScript.Echo o.InstanceID & " | q=" & o.VirtualQuantity & " res=" & o.Reservation & " lim=" & o.Limit & " alloc=" & o.AllocationUnits
Next
WScript.Echo "--- Msvm_MemorySettingData ---"
Set cols = v2.ExecQuery("SELECT * FROM Msvm_MemorySettingData")
For Each o In cols
  WScript.Echo o.InstanceID & " | q=" & o.VirtualQuantity & " dyn=" & o.DynamicEnabled & " min=" & o.Minimum & " max=" & o.Maximum & " alloc=" & o.AllocationUnits
Next
WScript.Echo "--- Msvm_VirtualSystemSettingData (SettingType, name) ---"
Set cols = v2.ExecQuery("SELECT InstanceID,ElementName,SettingType FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  WScript.Echo o.InstanceID & " | name=" & o.ElementName & " | settingType=" & o.SettingType
Next
