/*++

Copyright (C) Microsoft Corporation, All Rights Reserved

Module Name:

    Device.h

Abstract:

    This module contains the type definitions for the VirtualSerial sample
    driver's device callback class.

Environment:

    Windows Driver Framework

--*/

#pragma once

#define SYMBOLIC_LINK_NAME_LENGTH   32
#define SYMBOLIC_LINK_NAME_PREFIX   L"\\DosDevices\\Global\\"
#define REG_PATH_DEVICEMAP          L"HARDWARE\\DEVICEMAP"
#define SERIAL_DEVICE_MAP           L"SERIALCOMM"
#define REG_VALUENAME_PORTNAME      L"PortName"
#define REG_PATH_SERIALCOMM         REG_PATH_DEVICEMAP L"\\" SERIAL_DEVICE_MAP

typedef struct _DEVICE_CONTEXT
{
    WDFDEVICE       Device;

    ULONG           BaudRate;

    ULONG           ModemControlRegister;

    ULONG           FifoControlRegister;

    ULONG           LineControlRegister;

    UCHAR           ValidDataMask;

    SERIAL_TIMEOUTS Timeouts;

    BOOLEAN         CreatedLegacyHardwareKey;

    PWSTR           PdoName;

    HTS_VSP_CONFIG  Config;

    //
    // Lifecycle state (t_3a240c30). TransportState is one of
    // HTS_VSP_TRANSPORT_*; ClientThreadActive is incremented for the lifetime
    // of a ClientThread so cleanup can tell "the queue is orphaned" from "the
    // thread owns the in-flight request".
    //
    volatile LONG   TransportState;

    volatile LONG   ClientThreadActive;

    SOCKET          ServiceSocket;

    WSAEVENT        ServiceSocketEvent;

    SOCKET          ClientSocket;

    WSAEVENT        ClientSocketEvent;

    HANDLE          ThreadHandle;

    HANDLE          ThreadEvent;

    HANDLE          ClientThreadHandle; // for service client

    BOOL            TerminateThread;

    HTS_VSP_REPORT  Stats;

    HANDLE          ReadQueueEvent;

    WDFREQUEST      CurrentRequest;

    //
    // Set by QueueCreate so lifecycle paths (file cleanup, network teardown)
    // can reach the manual queues without going through the default queue.
    //
    struct _QUEUE_CONTEXT * QueueContext;

    HANDLE          CancelEvent;

    BOOL            UseIntervalTimer;

    LARGE_INTEGER   IntervalTimeRelative;

    ULONG           BytesFromLastRead;

    WDFTIMER        IntervalTimer;

    HANDLE          IntervalTimerEvent;

    BOOL            UseTotalTimer;

    LARGE_INTEGER   TotalTime;

    LARGE_INTEGER   TotalTimeRelative;

    WDFTIMER        TotalTimer;

    HANDLE          TotalTimerEvent;

    ULONG           NumberNeededForRead;

    BOOL            returnWithWhatsPresent;

    BOOL            os2ssreturn;

    BOOL            crunchDownToOne;

} DEVICE_CONTEXT, *PDEVICE_CONTEXT;

WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(DEVICE_CONTEXT, GetDeviceContext);

NTSTATUS
DeviceCreate(
    _In_  WDFDRIVER         Driver,
    _In_  PWDFDEVICE_INIT   DeviceInit,
    _Out_ PDEVICE_CONTEXT   *DeviceContext
    );

NTSTATUS
DeviceConfigure(
    _In_  PDEVICE_CONTEXT   DeviceContext
    );

NTSTATUS
DeviceGetPdoName(
    _In_  PDEVICE_CONTEXT   DeviceContext
    );

NTSTATUS
DeviceWriteLegacyHardwareKey(
    _In_  PWSTR             PdoName,
    _In_  PWSTR             ComPort,
    _In_  WDFDEVICE         Device
    );

EVT_WDF_DEVICE_CONTEXT_CLEANUP  EvtDeviceCleanup;

EVT_WDF_FILE_CLEANUP            EvtFileCleanupDevice;

ULONG
GetBaudRate(
    _In_  PDEVICE_CONTEXT   DeviceContext
    );

VOID
SetBaudRate(
    _In_  PDEVICE_CONTEXT   DeviceContext,
    _In_  ULONG             BaudRate
    );

ULONG *
GetModemControlRegisterPtr(
    _In_  PDEVICE_CONTEXT   DeviceContext
    );

ULONG *
GetFifoControlRegisterPtr(
    _In_  PDEVICE_CONTEXT   DeviceContext
    );

ULONG *
GetLineControlRegisterPtr(
    _In_  PDEVICE_CONTEXT   DeviceContext
    );

VOID
SetValidDataMask(
    _In_  PDEVICE_CONTEXT   DeviceContext,
    _In_  UCHAR             Mask
    );

VOID
SetTimeouts(
    _In_  PDEVICE_CONTEXT   DeviceContext,
    _In_  SERIAL_TIMEOUTS   Timeouts
    );

VOID
GetTimeouts(
    _In_  PDEVICE_CONTEXT   DeviceContext,
    _Out_ SERIAL_TIMEOUTS   *Timeouts
    );