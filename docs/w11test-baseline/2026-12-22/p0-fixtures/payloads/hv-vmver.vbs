' hv-vmver.vbs -- VM version / generation for w11test.
' WQL WHERE on Msvm_VirtualSystemSettingData.SettingType is rejected (0x80041017),
' so everything is filtered client-side.
Option Explicit
Dim loc, v2, cols, o
Set loc = CreateObject("WbemScripting.SWbemLocator")
Set v2 = loc.ConnectServer(".", "root\virtualization\v2")
Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
For Each o In cols
  On Error Resume Next
  Dim nm, st, ver, sub_, sb
  nm = o.ElementName
  st = o.SettingType
  If Err.Number = 0 Then
    If nm = "w11test" And st = 3 Then
      ver = o.Version
      sub_ = o.VirtualSystemSubType
      sb = o.SecureBootEnabled
      WScript.Echo "liveConfig: instance=" & o.InstanceID
      WScript.Echo "  version=" & ver
      WScript.Echo "  VirtualSystemSubType=" & sub_ & "  (Microsoft:Hyper-V:SubType:1 = Gen1, :2 = Gen2)"
      WScript.Echo "  SettingType=" & st
      WScript.Echo "  SecureBootEnabled=" & sb
    End If
  End If
  Err.Clear
  On Error Goto 0
Next
Set cols = v2.ExecQuery("SELECT * FROM Msvm_StorageAllocationSettingData")
For Each o In cols
  On Error Resume Next
  WScript.Echo "storage: " & o.ElementName & " | " & o.HostResource(0)
  Err.Clear
  On Error Goto 0
Next
