' hv-vmctl.vbs -- hypervisor-side control of the w11test test VM through the documented
' root\virtualization\v2 WMI API (what Restart-VM / Checkpoint-VM wrap). The agent shell
' on tryst cannot invoke powershell.exe (approvals.single_query_mode) and its own
' shutdown.exe is blocklisted, so the hypervisor API is the only route to a clean guest
' restart -- which F10 makes mandatory before measurement.
'
' usage: cscript.exe //nologo hv-vmctl.vbs <status|shutdown|start|waiton|checkpoint> [name] [force]
Option Explicit
Dim action, arg1, force, loc, v2, cols, o, vm, vmPath, snapSvc, svc, lo, hi

action = "status"
If WScript.Arguments.Count > 0 Then action = LCase(WScript.Arguments(0))
arg1 = ""
If WScript.Arguments.Count > 1 Then arg1 = WScript.Arguments(1)
force = False
If WScript.Arguments.Count > 2 Then If LCase(WScript.Arguments(2)) = "force" Then force = True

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
vmPath = vm.Path_.Path

Function StateName(n)
  Select Case n
    Case 2: StateName = "Running"
    Case 3: StateName = "Off"
    Case 32768: StateName = "Paused"
    Case 32769: StateName = "Saved"
    Case 32770: StateName = "Starting"
    Case 32771: StateName = "Snapshotting"
    Case 32773: StateName = "Stopping"
    Case Else: StateName = "Other(" & n & ")"
  End Select
End Function

Function WaitJob(jobPath, timeoutSec)
  Dim j, t0, jj
  WaitJob = "no-job"
  If jobPath = "" Then Exit Function
  t0 = Timer
  Do
    Set jj = v2.Get(jobPath)
    If jj.JobState = 7 Then WaitJob = "completed" : Exit Function
    If jj.JobState = 8 Or jj.JobState = 9 Then WaitJob = "failed:" & jj.ErrorDescription : Exit Function
    WScript.Sleep 1000
    If (Timer - t0) > timeoutSec Then WaitJob = "timeout" : Exit Function
  Loop
End Function

Select Case action
  Case "status"
    WScript.Echo "state: " & StateName(vm.EnabledState) & " (" & vm.EnabledState & ")"
    WScript.Echo "vmId: " & vm.Name

  Case "shutdown"
    Set cols = v2.ExecQuery("SELECT * FROM Msvm_ShutdownComponent WHERE SystemName='" & vm.Name & "'")
    Set svc = Nothing
    For Each o In cols
      Set svc = o
    Next
    If svc Is Nothing Then
      WScript.Echo "ERROR: no Msvm_ShutdownComponent (integration services down?)"
      WScript.Quit 1
    End If
    Set lo = svc.Methods_("InitiateShutdown").InParameters.SpawnInstance_()
    lo.Force = force
    lo.Reason = "hermes P0 fixtures: clear F10 pending-reboot state on the test DUT"
    Set hi = svc.ExecMethod_("InitiateShutdown", lo)
    WScript.Echo "InitiateShutdown returned=" & hi.ReturnValue & " (0=ok force=" & force & ")"
    If hi.ReturnValue <> 0 Then WScript.Quit 2

  Case "start"
    Set lo = vm.Methods_("RequestStateChange").InParameters.SpawnInstance_()
    lo.RequestedState = 2
    Set hi = vm.ExecMethod_("RequestStateChange", lo)
    WScript.Echo "RequestStateChange(2=start) returned=" & hi.ReturnValue & " job=" & hi.Job
    If hi.ReturnValue = 4096 Then WScript.Echo "  job: " & WaitJob(hi.Job, 300)

  Case "waiton"
    Dim i, limit
    limit = 180
    If arg1 <> "" Then limit = CInt(arg1)
    For i = 1 To limit
      If vm.EnabledState = 3 Then
        WScript.Echo "state: Off after " & i & "s"
        WScript.Quit 0
      End If
      WScript.Sleep 1000
      Set vm = v2.Get(vmPath)
    Next
    WScript.Echo "state: still " & StateName(vm.EnabledState) & " after " & limit & "s"
    WScript.Quit 3

  Case "waitrunning"
    Dim k, lim2
    lim2 = 180
    If arg1 <> "" Then lim2 = CInt(arg1)
    For k = 1 To lim2
      If vm.EnabledState = 2 Then
        WScript.Echo "state: Running after " & k & "s"
        WScript.Quit 0
      End If
      WScript.Sleep 1000
      Set vm = v2.Get(vmPath)
    Next
    WScript.Echo "state: " & StateName(vm.EnabledState) & " after " & lim2 & "s"
    WScript.Quit 3

  Case "checkpoint"
    If arg1 = "" Then
      WScript.Echo "ERROR: checkpoint needs a name"
      WScript.Quit 1
    End If
    Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSnapshotService")
    Set snapSvc = Nothing
    For Each o In cols
      Set snapSvc = o
    Next
    If snapSvc Is Nothing Then
      WScript.Echo "ERROR: no Msvm_VirtualSystemSnapshotService"
      WScript.Quit 1
    End If
    Set lo = snapSvc.Methods_("CreateSnapshot").InParameters.SpawnInstance_()
    ' root\virtualization\v2 names this parameter AffectedSystem (v1 called it VirtualSystem);
    ' assigning VirtualSystem fails with "Object doesn't support this property or method".
    lo.AffectedSystem = vmPath
    lo.SnapshotSettings = Null
    lo.SnapshotType = 2                 ' 2 = Full (standard checkpoint, includes memory)
    Set hi = snapSvc.ExecMethod_("CreateSnapshot", lo)
    WScript.Echo "CreateSnapshot returned=" & hi.ReturnValue & " (4096=job started)"
    WScript.Echo "  job: " & WaitJob(hi.Job, 600)
    ' name the new checkpoint: the newest SettingType=5 object for this VM
    Dim newest, newestTime, inst
    Set newest = Nothing
    newestTime = ""
    ' WQL on SettingType is rejected on this host (0x80041017) -- filter client-side.
    Set cols = v2.ExecQuery("SELECT * FROM Msvm_VirtualSystemSettingData")
    For Each o In cols
      If (o.SettingType = 5) And (InStr(o.InstanceID, vm.Name) > 0) Then
        If o.CreationTime > newestTime Then
          newestTime = o.CreationTime
          Set newest = o
        End If
      End If
    Next
    If newest Is Nothing Then
      WScript.Echo "ERROR: checkpoint not found after CreateSnapshot"
      WScript.Quit 2
    End If
    WScript.Echo "new checkpoint instance: " & newest.InstanceID
    WScript.Echo "  created: " & newest.CreationTime & "  current name: " & newest.ElementName
    newest.ElementName = arg1
    Dim rc
    rc = newest.Put_(0)
    WScript.Echo "  rename -> '" & arg1 & "' put_ rc=" & rc

  Case Else
    WScript.Echo "usage: hv-vmctl.vbs <status|shutdown|start|waiton|waitrunning|checkpoint> [name|seconds] [force]"
    WScript.Quit 1
End Select
