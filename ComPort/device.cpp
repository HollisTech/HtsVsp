/*++

Copyright (C) Microsoft Corporation, All Rights Reserved.

Module Name:

    Device.c

Abstract:

    This module contains the implementation of the VirtualSerial sample
    driver's device callback object.

    The VirtualSerial sample device does very little.  It does not implement
    either of the PNP interfaces so once the device is setup, it won't ever get
    any callbacks until the device is removed.

Environment:

    Windows Driver Framework

--*/

#include "internal.h"

// defined in network.cpp: atomic hand-off of deviceContext->CurrentRequest
void PortCompleteCurrentRequest(PDEVICE_CONTEXT deviceContext, NTSTATUS status);


VOID
EvtFileCleanupDevice(
    _In_ WDFFILEOBJECT FileObject
    )
/*++

Routine Description:

    F9 (t_3a240c30). The manual ReadQueue exists so the framework can cancel a
    pending read when the application exits -- but for a *manual* queue the
    framework only marks the request cancelled and leaves it in the queue. No
    ClientThread ever completes it, so a read whose handle closed stayed queued
    for ever and the next ClientThread consumed the dead request first (the
    "de-queues climbing, no socket events" picture).

    This callback drains the manual queues for the closing file object, and the
    in-flight request when the closing file owns it, so a later CONFIGURE + read
    starts from an empty queue.

--*/
{
    WDFDEVICE       device = WdfFileObjectGetDevice(FileObject);
    PDEVICE_CONTEXT deviceContext = GetDeviceContext(device);
    ULONG           cancelled;
    WDFREQUEST      current;

    deviceContext->Stats.fileCleanups++;
    Trace(TRACE_LEVEL_ERROR, "file cleanup: draining pending reads");

    cancelled = QueueCancelPendingReads(deviceContext, FileObject, "file cleanup");

    //
    // Requests from other handles are only dropped when no thread is left that
    // could ever serve them (otherwise a listening port must keep them: a peer
    // may connect at any moment).
    //
    if (deviceContext->ClientThreadActive == 0) {
        cancelled += QueueCancelPendingReads(deviceContext, NULL, "orphaned queue");
    }

    //
    // The in-flight request was dequeued, so the drain above cannot see it. It
    // belongs to this file -> complete it now if no thread owns it, or let the
    // thread do it (CancelEvent) if one is running -- completing it under a
    // running thread would race with its own completion path.
    //
    current = (WDFREQUEST)InterlockedCompareExchangePointer(
        (PVOID volatile *)&deviceContext->CurrentRequest, NULL, NULL);
    if ((current != NULL) && (WdfRequestGetFileObject(current) == FileObject)) {
        if (deviceContext->ClientThreadActive == 0) {
            PortCompleteCurrentRequest(deviceContext, STATUS_CANCELLED);
        }
        else {
            Trace(TRACE_LEVEL_ERROR,
                "file cleanup: current request %p belongs to the closing file; "
                "signalling the read thread", current);
            SetEvent(deviceContext->CancelEvent);
        }
    }

    Trace(TRACE_LEVEL_ERROR, "file cleanup: %u request(s) cancelled", cancelled);
}

NTSTATUS
DeviceCreate(
    _In_  WDFDRIVER         Driver,
    _In_  PWDFDEVICE_INIT   DeviceInit,
    _Out_ PDEVICE_CONTEXT   *DeviceContext
    )
/*++

  Routine Description:

    This method creates and initializs an instance of the VirtualSerial driver's
    device callback object.

  Arguments:

    FxDeviceInit - the settings for the device.

    Device - a location to store the referenced pointer to the device object.

  Return Value:

    Status

--*/
{
    NTSTATUS                status;
    WDF_OBJECT_ATTRIBUTES   attributes;
    WDFDEVICE               device;
    PDEVICE_CONTEXT         deviceContext;
    UNREFERENCED_PARAMETER  (Driver);

    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(
        &attributes,
        REQUEST_CONTEXT);

    WdfDeviceInitSetRequestAttributes(
        DeviceInit,
        &attributes);

    //
    // F9: a file-object cleanup callback is what lets the driver complete reads
    // whose handle has gone away -- without it the manual ReadQueue keeps them
    // for ever.
    //
    {
        WDF_FILEOBJECT_CONFIG  fileObjectConfig;
        WDF_OBJECT_ATTRIBUTES  fileObjectAttributes;

        WDF_FILEOBJECT_CONFIG_INIT(
            &fileObjectConfig,
            NULL,                       // EvtDeviceFileCreate
            NULL,                       // EvtFileClose
            EvtFileCleanupDevice);      // EvtFileCleanup

        WDF_OBJECT_ATTRIBUTES_INIT(&fileObjectAttributes);
        fileObjectAttributes.SynchronizationScope = WdfSynchronizationScopeNone;

        WdfDeviceInitSetFileObjectConfig(
            DeviceInit,
            &fileObjectConfig,
            &fileObjectAttributes);
    }

	WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(
		&attributes,
		DEVICE_CONTEXT);

    attributes.SynchronizationScope = WdfSynchronizationScopeDevice;
    attributes.EvtCleanupCallback   = EvtDeviceCleanup;

	status = WdfDeviceCreate(&DeviceInit,
		&attributes,
		&device);
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR,
            "Error: WdfDeviceCreate failed 0x%x", status);
        return status;
    }

    deviceContext = GetDeviceContext(device);
    RtlZeroMemory(deviceContext, sizeof(DEVICE_CONTEXT));
    deviceContext->Device = device;

    *DeviceContext = deviceContext;

    return status;
}


NTSTATUS
DeviceConfigure(
    _In_  PDEVICE_CONTEXT   DeviceContext
    )
/*++

  Routine Description:

    This method is called after the device callback object has been initialized
    and returned to the driver.  It would setup the device's queues and their
    corresponding callback objects.

  Arguments:

    FxDevice - the framework device object for which we're handling events.

  Return Value:

    status

--*/
{
    NTSTATUS                status;
    WDFDEVICE               device = DeviceContext->Device;
    WDFKEY                  key;
    LPGUID                  guid;
    errno_t                 errorNo;
    
    DECLARE_CONST_UNICODE_STRING(portName,          REG_VALUENAME_PORTNAME);
    DECLARE_UNICODE_STRING_SIZE (comPort,           10);
    DECLARE_UNICODE_STRING_SIZE (symbolicLinkName,  SYMBOLIC_LINK_NAME_LENGTH);

    DeviceContext->ServiceSocket = INVALID_SOCKET;
    DeviceContext->ClientSocket = INVALID_SOCKET;

    //
    // Identify as a virtual serial port
    //
    guid = (LPGUID) &GUID_DEVINTERFACE_COMPORT;

    //
    // Create device interface
    //
    status = WdfDeviceCreateDeviceInterface(
                            device,
                            guid,
                            NULL);
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR,
            "Error: Cannot create device interface");
        goto Exit;
    }

    //
    // Read the COM port number from the registry, which has been automatically
    // created by "MsPorts!PortsClassInstaller" if INF file says "Class=Ports"
    //
    status = WdfDeviceOpenRegistryKey(
                            device,
                            PLUGPLAY_REGKEY_DEVICE,
                            KEY_QUERY_VALUE,
                            WDF_NO_OBJECT_ATTRIBUTES,
                            &key);
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR,
            "Error: Failed to retrieve device hardware key root");
        goto Exit;
    }

    status = WdfRegistryQueryUnicodeString(
                            key,
                            &portName,
                            NULL,
                            &comPort);
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR,
            "Error: Failed to read PortName");
        goto Exit;
    }
        
    //
    // Manually create the symbolic link name. Length is the length in
    // bytes not including the NULL terminator.
    //
    // 6054 and 26035 are code analysis warnings that comPort.Buffer might
    // not be NULL terminated, while we know that they are. 
    //
    #pragma warning(suppress: 6054 26035)
    symbolicLinkName.Length = (USHORT)((wcslen(comPort.Buffer) * sizeof(wchar_t))
                                + sizeof(SYMBOLIC_LINK_NAME_PREFIX) - sizeof(UNICODE_NULL));
                                
    if (symbolicLinkName.Length >= symbolicLinkName.MaximumLength) {
        
        Trace(TRACE_LEVEL_ERROR, "Error: Buffer overflow when creating COM port name. Size"
            " is %d, buffer length is %d", symbolicLinkName.Length, symbolicLinkName.MaximumLength);
        status = STATUS_BUFFER_OVERFLOW;
        goto Exit;
    }
        
    errorNo = wcscpy_s(symbolicLinkName.Buffer,
                       SYMBOLIC_LINK_NAME_LENGTH,
                       SYMBOLIC_LINK_NAME_PREFIX);
                           
    if (errorNo != 0) {
        Trace(TRACE_LEVEL_ERROR, 
              "Failed to copy %ws to buffer with error %d",
              SYMBOLIC_LINK_NAME_PREFIX, errorNo);
        status = STATUS_INVALID_PARAMETER;
        goto Exit;
    }
        
    errorNo = wcscat_s(symbolicLinkName.Buffer,
                       SYMBOLIC_LINK_NAME_LENGTH,
                       comPort.Buffer);
                           
    if (errorNo != 0) {
        Trace(TRACE_LEVEL_ERROR, 
              "Failed to copy %ws to buffer with error %d",
              comPort.Buffer, errorNo);
        status = STATUS_INVALID_PARAMETER;
        goto Exit;
    }
                                
    //
    // Create symbolic link
    //
    status = WdfDeviceCreateSymbolicLink(
                            device,
                            &symbolicLinkName);
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR,
            "Error: Cannot create symbolic link %ws", symbolicLinkName.Buffer);
        goto Exit;
    }

    status = DeviceGetPdoName(DeviceContext);
    if (!NT_SUCCESS(status)) {
        goto Exit;
    }

    status = DeviceWriteLegacyHardwareKey(
                            DeviceContext->PdoName,
                            comPort.Buffer,
                            DeviceContext->Device);
    if (NT_SUCCESS(status)) {
        DeviceContext->CreatedLegacyHardwareKey = TRUE;
    }

    status = QueueCreate(DeviceContext);
    if (!NT_SUCCESS(status)) {
        goto Exit;
    }

    DeviceContext->ClientSocketEvent = WSACreateEvent();
    if (DeviceContext->ClientSocketEvent == WSA_INVALID_EVENT) {
        Trace(TRACE_LEVEL_ERROR, "WSACreateEvent error: %#x",
            WSAGetLastError());
        status = STATUS_UNSUCCESSFUL;
        goto Exit;
    }

    DeviceContext->ServiceSocketEvent = WSACreateEvent();
    if (DeviceContext->ServiceSocketEvent == WSA_INVALID_EVENT) {
        Trace(TRACE_LEVEL_ERROR, "WSACreateEvent error: %#x",
            WSAGetLastError());
        status = STATUS_UNSUCCESSFUL;
        goto Exit;
    }

    DeviceContext->ThreadEvent = CreateEvent(NULL, TRUE, FALSE, NULL); // manual reset
    if (DeviceContext->ThreadEvent == NULL) {
        Trace(TRACE_LEVEL_ERROR, "CreateEvent ThreadEvent error: %#x",
            GetLastError());
        status = STATUS_UNSUCCESSFUL;
        goto Exit;
    }

    DeviceContext->ReadQueueEvent = CreateEvent(NULL, FALSE, FALSE, NULL); // auto reset
    if (DeviceContext->ReadQueueEvent == NULL) {
        Trace(TRACE_LEVEL_ERROR, "CreateEvent ReadQueueEvent error: %#x",
            GetLastError());
        status = STATUS_UNSUCCESSFUL;
        goto Exit;
    }

    DeviceContext->CancelEvent = CreateEvent(NULL, FALSE, FALSE, NULL); // auto reset
    if (DeviceContext->CancelEvent == NULL) {
        Trace(TRACE_LEVEL_ERROR, "CreateEvent CancelEvent error: %#x",
            GetLastError());
        status = STATUS_UNSUCCESSFUL;
        goto Exit;
    }

    DeviceContext->IntervalTimerEvent = CreateEvent(NULL, FALSE, FALSE, NULL); // auto reset
    if (DeviceContext->IntervalTimerEvent == NULL) {
        Trace(TRACE_LEVEL_ERROR, "CreateEvent IntervalTimerEvent error: %#x",
            GetLastError());
        status = STATUS_UNSUCCESSFUL;
        goto Exit;
    }

    DeviceContext->TotalTimerEvent = CreateEvent(NULL, FALSE, FALSE, NULL); // auto reset
    if (DeviceContext->TotalTimerEvent == NULL) {
        Trace(TRACE_LEVEL_ERROR, "CreateEvent TotalTimerEvent error: %#x",
            GetLastError());
        status = STATUS_UNSUCCESSFUL;
        goto Exit;
    }

    WDF_TIMER_CONFIG  timerConfig;
    WDF_OBJECT_ATTRIBUTES  timerAttributes;

    WDF_TIMER_CONFIG_INIT(
        &timerConfig,
        EvtIntervalTimer);

    timerConfig.AutomaticSerialization = TRUE;

    WDF_OBJECT_ATTRIBUTES_INIT(&timerAttributes);
    timerAttributes.ParentObject = device;

    status = WdfTimerCreate(&timerConfig, &timerAttributes, &DeviceContext->IntervalTimer);
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR, "WdfTimerCreate IntervalTimer error: %#x",
           status);
        goto Exit;
    }

    WDF_TIMER_CONFIG_INIT(
        &timerConfig,
        EvtTotalTimer);

    timerConfig.AutomaticSerialization = TRUE;

    status = WdfTimerCreate(&timerConfig, &timerAttributes, &DeviceContext->TotalTimer);
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR, "WdfTimerCreate TotalTimer error: %#x",
            status);
        goto Exit;
    }

Exit:
    return status;
}


NTSTATUS
DeviceGetPdoName(
    _In_  PDEVICE_CONTEXT   DeviceContext
    )
{
    NTSTATUS                status;
    WDFDEVICE               device = DeviceContext->Device;
    WDF_OBJECT_ATTRIBUTES   attributes;
    WDFMEMORY               memory;

    WDF_OBJECT_ATTRIBUTES_INIT(&attributes);
    attributes.ParentObject = device;

    status = WdfDeviceAllocAndQueryProperty(
                            device,
                            DevicePropertyPhysicalDeviceObjectName,
                            NonPagedPoolNx,
                            &attributes,
                            &memory);
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR,
            "Error: Failed to query PDO name");
        goto Exit;
    }

    DeviceContext->PdoName = (PWCHAR) WdfMemoryGetBuffer(memory, NULL);
    Trace(TRACE_LEVEL_ERROR,
            "PDO Name is %ws", DeviceContext->PdoName);

Exit:
    return status;
}


NTSTATUS
DeviceWriteLegacyHardwareKey(
    _In_  PWSTR             PdoName,
    _In_  PWSTR             ComPort,
    _In_  WDFDEVICE         Device
    )
{
    WDFKEY                  key = NULL;
    NTSTATUS                status;
    UNICODE_STRING          pdoString = {0};
    UNICODE_STRING          comPort = {0};
    
    DECLARE_CONST_UNICODE_STRING(deviceSubkey, SERIAL_DEVICE_MAP);
                
    RtlInitUnicodeString(&pdoString, PdoName);  
    RtlInitUnicodeString(&comPort, ComPort);
   
    status = WdfDeviceOpenDevicemapKey(Device,
                                       &deviceSubkey,
                                       KEY_SET_VALUE,
                                       WDF_NO_OBJECT_ATTRIBUTES,
                                       &key);
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR,
            "Error: Failed to open DEVICEMAP\\SERIALCOMM key 0x%x", status);
        goto exit;
    }
    
    status = WdfRegistryAssignUnicodeString(key,
                                            &pdoString,
                                            &comPort);
                                            
    if (!NT_SUCCESS(status)) {
        Trace(TRACE_LEVEL_ERROR,
            "Error: Failed to write to DEVICEMAP\\SERIALCOMM key 0x%x", status);
        goto exit;
    }                                 

exit:

    if (key != NULL) {
        WdfRegistryClose(key);
        key = NULL;
    }

    return status;
}


VOID
EvtDeviceCleanup(
    _In_  WDFOBJECT         Object
    )
{
    WDFDEVICE               device = (WDFDEVICE) Object;
    PDEVICE_CONTEXT         deviceContext = GetDeviceContext(device);
    NTSTATUS                status;
    WDFKEY                  key = NULL;
    UNICODE_STRING          pdoString = {0};
    
    DECLARE_CONST_UNICODE_STRING(deviceSubkey, SERIAL_DEVICE_MAP);

    //
    // The device is being deleted: the queue objects' own cleanup callbacks have
    // already run (WDF runs children before parents), so they must not be
    // touched any more -- QueueCancelPendingReads() becomes a no-op. Pending
    // requests are cancelled by the framework on device removal; the F9 drain
    // that matters is the file-cleanup and re-configure path.
    //
    deviceContext->QueueContext = NULL;

    CloseNetwork(deviceContext);

    //
    // F11: the thread primitives (ThreadEvent, the two socket events) are
    // device lifetime -- CleanupNetwork/CloseNetwork no longer release them, so
    // this is where they go away, after the network is down.
    //
    DestroyThreadPrimitives(deviceContext);

    if (deviceContext->CreatedLegacyHardwareKey == TRUE) {
    
        RtlInitUnicodeString(&pdoString, deviceContext->PdoName);
    
        status = WdfDeviceOpenDevicemapKey(device,
                                           &deviceSubkey,
                                           KEY_SET_VALUE,
                                           WDF_NO_OBJECT_ATTRIBUTES,
                                           &key);
                                           
        if (!NT_SUCCESS(status)) {
            Trace(TRACE_LEVEL_ERROR,
                "Error: Failed to open DEVICEMAP\\SERIALCOMM key 0x%x", status);
            goto exit;
        }
        
        status = WdfRegistryRemoveValue(key,
                                        &pdoString);
        if (!NT_SUCCESS(status)) {
            Trace(TRACE_LEVEL_ERROR,
                "Error: Failed to delete %S key, 0x%x", pdoString.Buffer, status);  
            goto exit;
        }
        
        status = WdfRegistryRemoveKey(key);
        if (!NT_SUCCESS(status)) {
            Trace(TRACE_LEVEL_ERROR,
                "Error: Failed to delete %S, 0x%x", SERIAL_DEVICE_MAP, status);  
            goto exit;
        }           
    }

exit:

    if (deviceContext->ReadQueueEvent) {
        CloseHandle(deviceContext->ReadQueueEvent);
        deviceContext->ReadQueueEvent = NULL;
    }

    if (deviceContext->CancelEvent) {
        CloseHandle(deviceContext->CancelEvent);
        deviceContext->CancelEvent = NULL;
    }

    if (deviceContext->IntervalTimerEvent) {
        CloseHandle(deviceContext->IntervalTimerEvent);
        deviceContext->IntervalTimerEvent = NULL;
    }

    if (deviceContext->TotalTimerEvent) {
        CloseHandle(deviceContext->TotalTimerEvent);
        deviceContext->TotalTimerEvent = NULL;
    }

    if (deviceContext->IntervalTimer) {
        WdfTimerStop(deviceContext->IntervalTimer, TRUE);
        deviceContext->IntervalTimer = NULL;
    }

    if (deviceContext->TotalTimer) {
        WdfTimerStop(deviceContext->TotalTimer, TRUE);
        deviceContext->TotalTimer = NULL;
    }
    

    if (key != NULL) {
        WdfRegistryClose(key);
        key = NULL;
    }

    return;
}


ULONG
GetBaudRate(
    _In_  PDEVICE_CONTEXT   DeviceContext
    )
{
    return DeviceContext->BaudRate;
}

VOID
SetBaudRate(
    _In_  PDEVICE_CONTEXT   DeviceContext,
    _In_  ULONG             BaudRate
    )
{
    DeviceContext->BaudRate = BaudRate;
}

ULONG *
GetModemControlRegisterPtr(
    _In_  PDEVICE_CONTEXT   DeviceContext
    )
{
    return &DeviceContext->ModemControlRegister;
}

ULONG *
GetFifoControlRegisterPtr(
    _In_  PDEVICE_CONTEXT   DeviceContext
    )
{
    return &DeviceContext->FifoControlRegister;
}

ULONG *
GetLineControlRegisterPtr(
    _In_  PDEVICE_CONTEXT   DeviceContext
    )
{
    return &DeviceContext->LineControlRegister;
}

VOID
SetValidDataMask(
    _In_  PDEVICE_CONTEXT   DeviceContext,
    _In_  UCHAR             Mask
    )
{
    DeviceContext->ValidDataMask = Mask;
}

VOID
SetTimeouts(
    _In_  PDEVICE_CONTEXT   DeviceContext,
    _In_  SERIAL_TIMEOUTS   Timeouts
    )
{
    DeviceContext->Timeouts = Timeouts;
    Trace(TRACE_LEVEL_INFO, "ReadInterval %x ReadTotalMultiplier %x ReadTotalConstant %x",
        DeviceContext->Timeouts.ReadIntervalTimeout,
        DeviceContext->Timeouts.ReadTotalTimeoutMultiplier,
        DeviceContext->Timeouts.ReadTotalTimeoutConstant);
}

VOID
GetTimeouts(
    _In_  PDEVICE_CONTEXT   DeviceContext,
    _Out_ SERIAL_TIMEOUTS   *Timeouts
    )
{
    *Timeouts = DeviceContext->Timeouts;
}
