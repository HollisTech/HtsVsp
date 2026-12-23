#pragma once

#pragma comment(lib, "Ws2_32.lib")

_Success_(return == NO_ERROR)
UINT32 WinSockInitialize();

_Success_(return == NO_ERROR)
UINT32 WinSockCleanup();


_Success_(return == NO_ERROR)
UINT32 WinSockCreate(SOCKET * pSocket);

void CloseNetwork(
    PDEVICE_CONTEXT deviceContext);

//
// F11 (t_3a240c30): the events the read/accept loops wait on are device
// lifetime. EnsureThreadPrimitives() (re)creates them before a thread starts;
// DestroyThreadPrimitives() releases them in device cleanup.
//
NTSTATUS EnsureThreadPrimitives(PDEVICE_CONTEXT deviceContext);

void DestroyThreadPrimitives(PDEVICE_CONTEXT deviceContext);

void PortCompleteCurrentRequest(
    PDEVICE_CONTEXT deviceContext,
    NTSTATUS status);

UINT32 WinSockSend(PDEVICE_CONTEXT deviceContext,
    char* buffer,
    int length);

NTSTATUS
ConfigureService(PHTS_VSP_CONFIG vspConfig, PQUEUE_CONTEXT queueContext);

NTSTATUS
ConfigureClient(PHTS_VSP_CONFIG vspConfig, PQUEUE_CONTEXT queueContext);