#include "internal.h"
#include <iostream>
#include <string>

// defined below ClientThread; needed by the peer-disconnect paths
void cleanupSocket(PDEVICE_CONTEXT deviceContext);

_Success_(return == NO_ERROR)
UINT32 WinSockInitialize()
{
    UINT16  versionRequested = WINSOCK_VERSION;
    WSADATA wsaData = { 0 };
    UINT32  status =  WSAStartup(versionRequested,
        &wsaData);
    if (status != NO_ERROR) {
        Trace(TRACE_LEVEL_ERROR, "status: %#x",
            status);
    }

    return status;
}


_Success_(return == NO_ERROR)
UINT32 WinSockCleanup()
{
    UINT32 status = WSACleanup();
    if (status != NO_ERROR)
    {
        status = WSAGetLastError();

        Trace(TRACE_LEVEL_ERROR, "status: %#x",
            status);
    }

    return status;
}

_Success_(return == NO_ERROR)
UINT32 WinSockCreate(SOCKET * pSocket)
{
    UINT32 status = NO_ERROR;

    if (*pSocket != INVALID_SOCKET) {
        closesocket(*pSocket);
        *pSocket = INVALID_SOCKET;
    }
        
    *pSocket = socket(
        AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (*pSocket == INVALID_SOCKET)
    {
        status = WSAGetLastError();

        Trace(TRACE_LEVEL_ERROR, "socket() status: %#x",
            status);
    }

    return status;
}

//
// Complete the request the ClientThread currently owns, if any. The pointer is
// cleared atomically first, so a concurrent cancel (EvtFileCleanup signals
// CancelEvent, the thread completes) cannot double-complete it: exactly one
// path wins the exchange.
//
static void CompleteCurrentRequest(PDEVICE_CONTEXT deviceContext, NTSTATUS status)
{
    WDFREQUEST request = (WDFREQUEST)InterlockedExchangePointer(
        (PVOID volatile *)&deviceContext->CurrentRequest, NULL);

    if (request != NULL) {
        Trace(TRACE_LEVEL_ERROR, "complete current request %p with %#x",
            request, status);
        WdfRequestComplete(request, status);
    }
}

//
// CleanupNetwork() stops the running thread by setting TerminateThread and
// signalling the manual-reset ThreadEvent, and neither is cleared afterwards.
// A thread created after that -- a second IOCTL_HTSVSP_CONFIGURE, or any
// configure after the peer disconnected -- exits on its first loop test and the
// port never serves another read (t_cc824765, F8), so clear both before each
// start.
//
static void resetThreadState(PDEVICE_CONTEXT deviceContext)
{
    deviceContext->TerminateThread = false;
    if (deviceContext->ThreadEvent != NULL) {
        ResetEvent(deviceContext->ThreadEvent);
    }
}

//
// F11 (t_3a240c30). The cross-thread primitives the read loop waits on are
// device-lifetime state, but teardown used to close some of them: CloseNetwork
// (the path behind IOCTL_HTSVSP_CONFIGURE{closeConnections}, i.e. `vspControl
// --stop`) closed ThreadEvent and left it NULL, and only ClientSocketEvent was
// ever re-created by the next configure. The new ClientThread then waited on an
// array with a NULL handle, so WSAWaitForMultipleEvents() failed on every
// iteration: the thread stayed alive, dequeued reads, sent and received
// nothing, and never counted a socket event -- "dials out, writes work, reads
// hang". EnsureThreadPrimitives() recreates anything a teardown closed and is
// called by both configure paths before a thread is started.
//
NTSTATUS EnsureThreadPrimitives(PDEVICE_CONTEXT deviceContext)
{
    if (deviceContext->ThreadEvent == NULL) {
        deviceContext->ThreadEvent = CreateEvent(NULL, TRUE, FALSE, NULL); // manual reset
        if (deviceContext->ThreadEvent == NULL) {
            Trace(TRACE_LEVEL_ERROR, "CreateEvent ThreadEvent error: %#x", GetLastError());
            return STATUS_INSUFFICIENT_RESOURCES;
        }
    }
    if (deviceContext->ClientSocketEvent == WSA_INVALID_EVENT) {
        deviceContext->ClientSocketEvent = WSACreateEvent();
        if (deviceContext->ClientSocketEvent == WSA_INVALID_EVENT) {
            Trace(TRACE_LEVEL_ERROR, "WSACreateEvent (client) error: %#x", WSAGetLastError());
            return STATUS_INSUFFICIENT_RESOURCES;
        }
    }
    if (deviceContext->ServiceSocketEvent == WSA_INVALID_EVENT) {
        deviceContext->ServiceSocketEvent = WSACreateEvent();
        if (deviceContext->ServiceSocketEvent == WSA_INVALID_EVENT) {
            Trace(TRACE_LEVEL_ERROR, "WSACreateEvent (service) error: %#x", WSAGetLastError());
            return STATUS_INSUFFICIENT_RESOURCES;
        }
    }
    if (deviceContext->ReadQueueEvent == NULL) {
        deviceContext->ReadQueueEvent = CreateEvent(NULL, FALSE, FALSE, NULL); // auto reset
        if (deviceContext->ReadQueueEvent == NULL) {
            Trace(TRACE_LEVEL_ERROR, "CreateEvent ReadQueueEvent error: %#x", GetLastError());
            return STATUS_INSUFFICIENT_RESOURCES;
        }
    }
    if (deviceContext->CancelEvent == NULL) {
        deviceContext->CancelEvent = CreateEvent(NULL, FALSE, FALSE, NULL); // auto reset
        if (deviceContext->CancelEvent == NULL) {
            Trace(TRACE_LEVEL_ERROR, "CreateEvent CancelEvent error: %#x", GetLastError());
            return STATUS_INSUFFICIENT_RESOURCES;
        }
    }
    if (deviceContext->IntervalTimerEvent == NULL) {
        deviceContext->IntervalTimerEvent = CreateEvent(NULL, FALSE, FALSE, NULL); // auto reset
        if (deviceContext->IntervalTimerEvent == NULL) {
            Trace(TRACE_LEVEL_ERROR, "CreateEvent IntervalTimerEvent error: %#x", GetLastError());
            return STATUS_INSUFFICIENT_RESOURCES;
        }
    }
    if (deviceContext->TotalTimerEvent == NULL) {
        deviceContext->TotalTimerEvent = CreateEvent(NULL, FALSE, FALSE, NULL); // auto reset
        if (deviceContext->TotalTimerEvent == NULL) {
            Trace(TRACE_LEVEL_ERROR, "CreateEvent TotalTimerEvent error: %#x", GetLastError());
            return STATUS_INSUFFICIENT_RESOURCES;
        }
    }

    return STATUS_SUCCESS;
}

//
// Device teardown only: the thread primitives outlive every transport, so they
// are released once, here, and never by CleanupNetwork/CloseNetwork.
//
void DestroyThreadPrimitives(PDEVICE_CONTEXT deviceContext)
{
    if (deviceContext->ThreadEvent != NULL) {
        CloseHandle(deviceContext->ThreadEvent);
        deviceContext->ThreadEvent = NULL;
    }
    if (deviceContext->ClientSocketEvent != WSA_INVALID_EVENT) {
        WSACloseEvent(deviceContext->ClientSocketEvent);
        deviceContext->ClientSocketEvent = WSA_INVALID_EVENT;
    }
    if (deviceContext->ServiceSocketEvent != WSA_INVALID_EVENT) {
        WSACloseEvent(deviceContext->ServiceSocketEvent);
        deviceContext->ServiceSocketEvent = WSA_INVALID_EVENT;
    }
}

#define RECONNECT_MAX_ATTEMPTS    10
#define RECONNECT_FIRST_DELAY_MS  200
#define RECONNECT_MAX_DELAY_MS    2000

//
// One dial attempt against deviceContext->Config (client mode). Leaves
// ClientSocket either connected and event-selected, or INVALID_SOCKET.
//
static BOOLEAN ConnectClientSocket(PDEVICE_CONTEXT deviceContext)
{
    struct addrinfo hints = { };
    struct addrinfo* srvAddr = NULL;
    struct addrinfo* addr = NULL;
    BOOLEAN connected = FALSE;
    UINT32  result;

    hints.ai_flags = 0;
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;

    std::string port = std::to_string(deviceContext->Config.port);

    result = WinSockCreate(&deviceContext->ClientSocket);
    if (result != NO_ERROR) {
        Trace(TRACE_LEVEL_ERROR, "WinSockCreate error: %#x", result);
        return FALSE;
    }

    result = getaddrinfo(deviceContext->Config.address, port.c_str(), &hints, &srvAddr);
    if (result != NO_ERROR) {
        Trace(TRACE_LEVEL_ERROR, "getaddrinfo(%s) error %#x",
            deviceContext->Config.address, result);
        goto done;
    }

    for (addr = srvAddr; addr != NULL; addr = addr->ai_next) {
        // we can retry connect on each available addresses.
        if (connect(deviceContext->ClientSocket, addr->ai_addr,
                    (int)addr->ai_addrlen) == NO_ERROR) {
            connected = TRUE;
            break;
        }
    }

    if (!connected) {
        Trace(TRACE_LEVEL_ERROR, "connect(%s:%u) error %#x",
            deviceContext->Config.address,
            (unsigned)deviceContext->Config.port,
            WSAGetLastError());
        goto done;
    }

    //
    // F11: clear any signal the previous socket left on the shared event before
    // associating the new one, so the read loop cannot take a stale signal for
    // an event on this connection. (WSAEventSelect signals the event itself if
    // data has already arrived, so this cannot lose a real FD_READ.)
    //
    WSAResetEvent(deviceContext->ClientSocketEvent);

    // note that this sets the TCP_NODELAY property on the socket.
    if (WSAEventSelect(deviceContext->ClientSocket,
                       deviceContext->ClientSocketEvent, FD_READ) == SOCKET_ERROR) {
        Trace(TRACE_LEVEL_ERROR, "WSAEventSelect error: %#x", WSAGetLastError());
        connected = FALSE;
        goto done;
    }

    {
        int yes = 1;
        if (setsockopt(deviceContext->ClientSocket, IPPROTO_TCP, TCP_NODELAY,
                       (char*)&yes, sizeof(yes)) == SOCKET_ERROR) {
            Trace(TRACE_LEVEL_ERROR, "setsockopt NO_DELAY error: %#x", WSAGetLastError());
            connected = FALSE;
            goto done;
        }
    }

    Trace(TRACE_LEVEL_INFO, "connected to %s:%u",
        deviceContext->Config.address, (unsigned)deviceContext->Config.port);

done:
    if (srvAddr) {
        freeaddrinfo(srvAddr);
    }
    if (!connected && deviceContext->ClientSocket != INVALID_SOCKET) {
        closesocket(deviceContext->ClientSocket);
        deviceContext->ClientSocket = INVALID_SOCKET;
    }
    return connected;
}

//
// F8 (second half): the peer went away in client mode. Re-dial with a bounded
// backoff instead of breaking out of the read loop, so the port serves reads
// again without the application re-issuing IOCTL_HTSVSP_CONFIGURE. While the
// attempt series runs TransportState is CLIENT_DOWN, which makes EvtIoRead fail
// immediately with STATUS_DEVICE_NOT_CONNECTED -- a read is never left pending.
// Returns TRUE when a new connection is up, FALSE when the thread must exit
// (terminate requested, or the attempt budget is spent and the port falls back
// to TRANSPORT_NONE).
//
static BOOLEAN ReconnectClient(PDEVICE_CONTEXT deviceContext)
{
    DWORD delay = RECONNECT_FIRST_DELAY_MS;
    ULONG attempt;

    deviceContext->TransportState = HTS_VSP_TRANSPORT_CLIENT_DOWN;

    for (attempt = 1; attempt <= RECONNECT_MAX_ATTEMPTS; attempt++) {
        if (deviceContext->TerminateThread) {
            return FALSE;
        }
        if (ConnectClientSocket(deviceContext)) {
            deviceContext->Stats.reconnects++;
            deviceContext->TransportState = HTS_VSP_TRANSPORT_CLIENT_UP;
            Trace(TRACE_LEVEL_ERROR,
                "re-connected to %s:%u after %u attempt(s)",
                deviceContext->Config.address,
                (unsigned)deviceContext->Config.port,
                attempt);
            return TRUE;
        }
        if (attempt == RECONNECT_MAX_ATTEMPTS) {
            break;
        }
        // interruptible backoff -- ThreadEvent is the terminate signal
        if (WaitForSingleObject(deviceContext->ThreadEvent, delay) == WAIT_OBJECT_0) {
            return FALSE;
        }
        delay = (delay * 2 > RECONNECT_MAX_DELAY_MS) ? RECONNECT_MAX_DELAY_MS : delay * 2;
    }

    deviceContext->Stats.reconnectGiveUps++;
    deviceContext->TransportState = HTS_VSP_TRANSPORT_NONE;
    Trace(TRACE_LEVEL_ERROR,
        "gave up after %u re-connect attempt(s); reads fail fast with "
        "STATUS_DEVICE_NOT_CONNECTED until the application re-configures",
        RECONNECT_MAX_ATTEMPTS);
    return FALSE;
}

//
// Same hand-off as CompleteCurrentRequest, but with an information value: the
// slot is emptied first and the request is only completed if this call still
// owned it, so a concurrent teardown cannot complete the same request twice.
//
static void CompleteCurrentRequestWithInformation(
    PDEVICE_CONTEXT deviceContext,
    WDFREQUEST      request,
    NTSTATUS        status,
    ULONG_PTR       information)
{
    WDFREQUEST owned = (WDFREQUEST)InterlockedExchangePointer(
        (PVOID volatile *)&deviceContext->CurrentRequest, NULL);

    if (owned == request) {
        WdfRequestCompleteWithInformation(request, status, information);
    }
}

//
// Public hand-off used by EvtFileCleanupDevice (device.cpp): completes whatever
// request the read thread currently owns, if any.
//
void PortCompleteCurrentRequest(PDEVICE_CONTEXT deviceContext, NTSTATUS status)
{
    CompleteCurrentRequest(deviceContext, status);
}

void CleanupNetwork(PDEVICE_CONTEXT deviceContext)
{
    WdfTimerStop(deviceContext->IntervalTimer, FALSE);
    WdfTimerStop(deviceContext->TotalTimer, FALSE);

    if (deviceContext->ThreadHandle != NULL) {
        DWORD result = WAIT_FAILED;
        BOOLEAN threadStopped = FALSE;
        deviceContext->TerminateThread = true;
        if (deviceContext->ThreadEvent != NULL) {
            SetEvent(deviceContext->ThreadEvent);
            result = WaitForSingleObject(deviceContext->ThreadHandle, 5000);
            threadStopped = (result == WAIT_OBJECT_0);
            if (!threadStopped) {
                //
                // The thread did not take the terminate event: kill it. Note the
                // old code passed ThreadEvent here -- an event handle where a
                // thread handle belongs -- so this "hard stop" never actually
                // stopped the thread (t_3a240c30).
                //
                Trace(TRACE_LEVEL_ERROR,
                    "thread did not stop in 5000ms (wait=%lu); terminating it", result);
                TerminateThread(deviceContext->ThreadHandle, 1);
            }
        }
        CloseHandle(deviceContext->ThreadHandle);
        deviceContext->ThreadHandle = NULL;
    }


    //
    // F11: no thread primitive is closed here. This runs on every re-configure
    // (`CONFIGURE{closeConnections}` / `vspControl --stop`) and a
    // closed-and-not-recreated ThreadEvent is exactly what made the next thread
    // wait on an invalid array. They are device lifetime; DestroyThreadPrimitives()
    // releases them in device cleanup.
    //

    if (deviceContext->ServiceSocket != INVALID_SOCKET) {
        closesocket(deviceContext->ServiceSocket);
        deviceContext->ServiceSocket = INVALID_SOCKET;
    }
    if (deviceContext->ClientSocket != INVALID_SOCKET) {
        closesocket(deviceContext->ClientSocket);
        deviceContext->ClientSocket = INVALID_SOCKET;
    }

    if (deviceContext->ClientThreadHandle != NULL) {
        TerminateThread(deviceContext->ClientThreadHandle, 1);
        CloseHandle(deviceContext->ClientThreadHandle);
        deviceContext->ClientThreadHandle = NULL;
    }

    //
    // F9: once the transport is down nothing may be left pending. A request the
    // thread still owned (only possible after the TerminateThread above) and
    // every request sitting in the manual queues -- including ones whose handle
    // has already gone away -- is completed here with STATUS_CANCELLED, so a
    // later ClientThread starts on an empty queue instead of consuming a dead
    // request first.
    //
    CompleteCurrentRequest(deviceContext, STATUS_CANCELLED);
    QueueCancelPendingReads(deviceContext, NULL, "network teardown");

    deviceContext->TransportState = HTS_VSP_TRANSPORT_NONE;
}


void CloseNetwork(
    PDEVICE_CONTEXT deviceContext)
{
	CleanupNetwork(deviceContext);

    //
    // F11: the transport is closed, the thread primitives are not. Closing
    // ThreadEvent here (the old code did) left every later configure with a
    // NULL handle in the read loop's wait array -- the client dialled out,
    // wrote, and never got a socket event.
    //
    if (deviceContext->ServiceSocket != INVALID_SOCKET) {
        closesocket(deviceContext->ServiceSocket);
        deviceContext->ServiceSocket = INVALID_SOCKET;
    }
    if (deviceContext->ClientSocket != INVALID_SOCKET) {
        closesocket(deviceContext->ClientSocket);
        deviceContext->ClientSocket = INVALID_SOCKET;
    }

    //
    // A socket event must be re-armed for the next socket: drop any signal the
    // old connection left behind, so the next ClientThread cannot mistake it
    // for an event on the new one.
    //
    if (deviceContext->ClientSocketEvent != WSA_INVALID_EVENT) {
        WSAResetEvent(deviceContext->ClientSocketEvent);
    }
    if (deviceContext->ServiceSocketEvent != WSA_INVALID_EVENT) {
        WSAResetEvent(deviceContext->ServiceSocketEvent);
    }
}

//
// try to send. Ignore failures.
//
UINT32 WinSockSend(PDEVICE_CONTEXT deviceContext,
    char* buffer,
    int length)
{
    if (deviceContext->ClientSocket != INVALID_SOCKET) {
        int sent = 0;
        while (sent < length) {
            int result = send(deviceContext->ClientSocket, buffer + sent, length - sent, 0);
            if (result == SOCKET_ERROR) {
                Trace(TRACE_LEVEL_ERROR, "send error %#x",
                    WSAGetLastError());
                break;
            }
            if (result == 0) {
                Trace(TRACE_LEVEL_ERROR, "send  returned zero!");
                break;
            }
            sent += result;
            deviceContext->Stats.bytesWritten += result;
        }
    }
    return NO_ERROR;
}

void calculateReadTimers(PDEVICE_CONTEXT deviceContext)
{
    PREQUEST_CONTEXT requestContext = GetRequestContext(deviceContext->CurrentRequest);
    deviceContext->NumberNeededForRead = requestContext->Length;

    WdfTimerStop(deviceContext->IntervalTimer, FALSE);
    WdfTimerStop(deviceContext->TotalTimer, FALSE);

    deviceContext->returnWithWhatsPresent = FALSE;
    deviceContext->os2ssreturn = FALSE;
    deviceContext->crunchDownToOne = FALSE;
    deviceContext->UseTotalTimer = FALSE;
    deviceContext->UseIntervalTimer = FALSE;

    ULONG multiplierVal = 0;
    ULONG constantVal = 0;
    LARGE_INTEGER totalTime = { 0 };
    SERIAL_TIMEOUTS timeoutsForIrp = deviceContext->Timeouts;

    if (timeoutsForIrp.ReadIntervalTimeout &&
        (timeoutsForIrp.ReadIntervalTimeout !=
            MAXULONG)) 
    {
        deviceContext->UseIntervalTimer = TRUE;
        deviceContext->IntervalTimeRelative.QuadPart = WDF_REL_TIMEOUT_IN_MS(timeoutsForIrp.ReadIntervalTimeout);
        deviceContext->BytesFromLastRead =  0;
        Trace(TRACE_LEVEL_VERBOSE, "UseIntervalTimer: %I64x", deviceContext->IntervalTimeRelative.QuadPart);
    }
    if (timeoutsForIrp.ReadIntervalTimeout == MAXULONG) {
        //
        // We need to do special return quickly stuff here.
        //
        // 1) If both constant and multiplier are
        //    0 then we return immediately with whatever
        //    we've got, even if it was zero.
        //
        // 2) If constant and multiplier are not MAXULONG
        //    then return immediately if any characters
        //    are present, but if nothing is there, then
        //    use the timeouts as specified.
        //
        // 3) If multiplier is MAXULONG then do as in
        //    "2" but return when the first character
        //    arrives.
        //
        if (!timeoutsForIrp.ReadTotalTimeoutConstant &&
            !timeoutsForIrp.ReadTotalTimeoutMultiplier) {

            deviceContext->returnWithWhatsPresent = TRUE;

        }
        else if ((timeoutsForIrp.ReadTotalTimeoutConstant != MAXULONG)
            &&
            (timeoutsForIrp.ReadTotalTimeoutMultiplier
                != MAXULONG)) {

            deviceContext->UseTotalTimer = TRUE;
            deviceContext->os2ssreturn = TRUE;
            multiplierVal = timeoutsForIrp.ReadTotalTimeoutMultiplier;
            constantVal = timeoutsForIrp.ReadTotalTimeoutConstant;

            Trace(TRACE_LEVEL_INFO, "UseTotalTimer: os2ssreturn");

        }
        else if ((timeoutsForIrp.ReadTotalTimeoutConstant != MAXULONG)
            &&
            (timeoutsForIrp.ReadTotalTimeoutMultiplier
                == MAXULONG)) {

            deviceContext->UseTotalTimer = TRUE;
            deviceContext->os2ssreturn = TRUE;
            deviceContext->crunchDownToOne = TRUE;
            multiplierVal = 0;
            constantVal = timeoutsForIrp.ReadTotalTimeoutConstant;
            Trace(TRACE_LEVEL_INFO, "UseTotalTimer: os2ssreturn and crunchDownToOne");

        }
    }
    else {
        //
        // If both the multiplier and the constant are
        // zero then don't do any total timeout processing.
        //
        if (timeoutsForIrp.ReadTotalTimeoutMultiplier ||
            timeoutsForIrp.ReadTotalTimeoutConstant) {
            //
            // We have some timer values to calculate.
            //
            deviceContext->UseTotalTimer = TRUE;
            multiplierVal = timeoutsForIrp.ReadTotalTimeoutMultiplier;
            constantVal = timeoutsForIrp.ReadTotalTimeoutConstant;

        }
    }

    if (deviceContext->UseTotalTimer) {

        deviceContext->TotalTimeRelative.QuadPart = WDF_REL_TIMEOUT_IN_MS(
            ((UInt32x32To64(deviceContext->NumberNeededForRead,
            multiplierVal) 
                + constantVal))); 
        Trace(TRACE_LEVEL_VERBOSE, "UseTotalTimer: %I64x", 
            deviceContext->TotalTimeRelative.QuadPart);

    }

}

// returns true if the request was completed else false.
void processRequest(PDEVICE_CONTEXT deviceContext,
    WSANETWORKEVENTS * networkEvents)
{
    WDFREQUEST readRequest = deviceContext->CurrentRequest;
    PREQUEST_CONTEXT requestContext = GetRequestContext(readRequest);

    int result = recv(deviceContext->ClientSocket, 
        (char*)requestContext->Buffer + requestContext->Information,
        (int)requestContext->Length - requestContext->Information, 0);
    if (result > 0) { 
        // if result is less than length, this request
        // should respect the read timers and wait for more
        // data if required. 
        // If deviceContext->returnWithWhatsPresent is true,
        // just complete the request.
        Trace(TRACE_LEVEL_VERBOSE, "recv %d bytes. Len: %d req: %p Info: %d Needed: %d",
            result,
            requestContext->Length,
            readRequest,
            requestContext->Information,
            deviceContext->NumberNeededForRead);

        deviceContext->Stats.sockRecvData++;
        deviceContext->Stats.bytesRead += result;
        deviceContext->NumberNeededForRead -= result;
        requestContext->Information += result;
        deviceContext->BytesFromLastRead = result;

        if (deviceContext->returnWithWhatsPresent ||
            (0 == deviceContext->NumberNeededForRead) ||
            (deviceContext->os2ssreturn &&
                requestContext->Information))
        {
            Trace(TRACE_LEVEL_VERBOSE, "complete req %p info %d",
                readRequest,
                requestContext->Information);
            CompleteCurrentRequestWithInformation(deviceContext, readRequest,
                STATUS_SUCCESS, requestContext->Information);
        }
        return;
    }
    if (result == 0) { // the peer closed its side
        Trace(TRACE_LEVEL_ERROR, "recv 0: peer closed the connection");
        CompleteCurrentRequest(deviceContext, STATUS_CONNECTION_ABORTED);
        if (deviceContext->ClientSocket != INVALID_SOCKET) {
            cleanupSocket(deviceContext);
        }
        return;
    }
    // error returned from recv.
    // EWOULDBLOCK is expected
    // any other error is a damaged connection
    int wsaError = WSAGetLastError();
    if (wsaError == WSAEWOULDBLOCK) {
        if (FD_READ & networkEvents->lNetworkEvents) {

            networkEvents->lNetworkEvents = 0;
        }
        deviceContext->BytesFromLastRead = 0;
        Trace(TRACE_LEVEL_VERBOSE, "recv error: WSAEWOULDBLOCK");
        return;
    }
    // any other recv error is a broken connection.
    Trace(TRACE_LEVEL_ERROR, "recv error: %#x unexpected. Socket closed.", wsaError);
    CompleteCurrentRequest(deviceContext, STATUS_CONNECTION_ABORTED);
    if (deviceContext->ClientSocket != INVALID_SOCKET) {
        cleanupSocket(deviceContext);
    }
    return;
}

DWORD ClientThread(PVOID context)
{
    PQUEUE_CONTEXT queueContext = (PQUEUE_CONTEXT)context;
    PDEVICE_CONTEXT deviceContext = queueContext->DeviceContext;

    HANDLE eventArray[] = {
        deviceContext->ClientSocketEvent,
        deviceContext->ThreadEvent,
        deviceContext->ReadQueueEvent,
        deviceContext->CancelEvent,
        deviceContext->IntervalTimerEvent,
        deviceContext->TotalTimerEvent
    };
    DWORD nEvents = sizeof(eventArray) / sizeof(HANDLE);

    //
    // F11: WSAWaitForMultipleEvents() rejects an array containing a NULL handle,
    // and a thread that keeps calling it would spin for ever: reads dequeued,
    // no socket event ever processed, no IRP ever completed. Refuse to run in
    // that state instead of failing silently.
    //
    for (DWORD i = 0; i < nEvents; i++) {
        if (eventArray[i] == NULL) {
            Trace(TRACE_LEVEL_ERROR,
                "ClientThread: wait handle %lu is NULL (ThreadEvent=%p); refusing to run",
                i, deviceContext->ThreadEvent);
            deviceContext->TransportState = HTS_VSP_TRANSPORT_NONE;
            return 1;
        }
    }

    deviceContext->CurrentRequest = NULL;
    InterlockedIncrement(&deviceContext->ClientThreadActive);
    //
    // loop until terminated.
    //
    WSANETWORKEVENTS networkEvents = { 0 };
    BOOL waitTimeout = false;
    BOOLEAN waitFailed = false;

    while (!deviceContext->TerminateThread && !waitFailed)
    {
        NTSTATUS status;
        WDFREQUEST readRequest;

        if (deviceContext->ClientSocket == INVALID_SOCKET)
        {
            //
            // The transport went away: the peer closed, recv reported a broken
            // connection, or the socket was torn down under us. The in-flight
            // read fails with a named status instead of hanging.
            //
            deviceContext->Stats.peerDisconnects++;
            CompleteCurrentRequest(deviceContext, STATUS_CONNECTION_ABORTED);

            if ((deviceContext->TransportState == HTS_VSP_TRANSPORT_CLIENT_UP) ||
                (deviceContext->TransportState == HTS_VSP_TRANSPORT_CLIENT_DOWN))
            {
                //
                // Client mode: re-dial on our own. Reads issued while the
                // attempt series runs fail fast (EvtIoRead, CLIENT_DOWN).
                //
                if (!ReconnectClient(deviceContext)) {
                    //
                    // The attempt budget is spent (or a teardown is in flight):
                    // nothing can serve a read any more, so fail the ones
                    // already queued too instead of leaving them behind a dead
                    // thread.
                    //
                    QueueCancelPendingReads(deviceContext, NULL, "reconnect gave up");
                    break;
                }
                networkEvents.lNetworkEvents = 0;
                WSAResetEvent(deviceContext->ClientSocketEvent);
                continue;
            }

            //
            // Service mode: the peer is gone. Leave the read loop so
            // ServiceThread can accept the next connection; reads that arrive
            // meanwhile stay queued for it (that is what a listening port is
            // for) and are bounded by the serial timeouts and by F9's drain.
            //
            Trace(TRACE_LEVEL_ERROR, "peer closed; leaving the read loop");
            break;
        }

        if (!deviceContext->CurrentRequest) {
            status = WdfIoQueueRetrieveNextRequest(queueContext->ReadQueue, &readRequest);
            if (NT_SUCCESS(status)) {
                deviceContext->CurrentRequest = readRequest;
                deviceContext->Stats.readDequeue++;
                calculateReadTimers(deviceContext);
            }
        }

        if ((deviceContext->CurrentRequest) &&
            ((FD_READ & networkEvents.lNetworkEvents) ||
                (waitTimeout)))
        {
            if (waitTimeout) {
                waitTimeout = false;
            }
            processRequest(deviceContext, &networkEvents);
		}
		// either consumes CurrentRequest by completing it
		// or the CurrentRequest needs to wait for more data.
	    // if the request was not completed wait for events
        if (deviceContext->CurrentRequest) {
            //
            // mark request cancelable.
            //
            status = WdfRequestMarkCancelableEx(deviceContext->CurrentRequest, EvtReadRequestCancel);
            if (!NT_SUCCESS(status)) {
                WdfRequestComplete(deviceContext->CurrentRequest, status);
                deviceContext->CurrentRequest = NULL;
                continue;
            }
            // set up timers
            if (deviceContext->UseIntervalTimer) {
                Trace(TRACE_LEVEL_VERBOSE, "set interval timer to %I64x",
                    deviceContext->IntervalTimeRelative.QuadPart);
                WdfTimerStart(deviceContext->IntervalTimer, deviceContext->IntervalTimeRelative.QuadPart);
            }
            else {
                WdfTimerStop(deviceContext->IntervalTimer, FALSE);
            }
            if (deviceContext->UseTotalTimer) {
                Trace(TRACE_LEVEL_VERBOSE, "set total timer to %I64x",
                    deviceContext->TotalTimeRelative.QuadPart);
                WdfTimerStart(deviceContext->TotalTimer, deviceContext->TotalTimeRelative.QuadPart);
            }
            else {
                WdfTimerStop(deviceContext->TotalTimer, FALSE);
            }
        }
        DWORD timeout = INFINITE;
        if (deviceContext->CurrentRequest &&
            !deviceContext->UseIntervalTimer &&
            !deviceContext->UseTotalTimer) {
            timeout = 500;
        }
        DWORD eventIndex = WSAWaitForMultipleEvents(nEvents, eventArray, false, 
            timeout,
            true);
        if (deviceContext->CurrentRequest) {
            WdfRequestUnmarkCancelable(deviceContext->CurrentRequest);
        }

        switch (eventIndex) {
        case WAIT_TIMEOUT:
        {
            waitTimeout = true;

            if (deviceContext->CurrentRequest) {
                PREQUEST_CONTEXT requestContext = GetRequestContext(deviceContext->CurrentRequest);
                requestContext->WaitTimeouts++;

                if (requestContext->WaitTimeouts >= Globals.WaitUnits) {
                    deviceContext->Stats.waitTimeouts++;
                    ULONG level = requestContext->Information ? TRACE_LEVEL_INFO : TRACE_LEVEL_VERBOSE;
                    Trace(level, "complete request STATUS_TIMEOUT n= %d Info: %d",
                        requestContext->WaitTimeouts,
                        requestContext->Information);
                    // ? if information > 0 STATUS_SUCCESS?
                    CompleteCurrentRequestWithInformation(deviceContext,
                        deviceContext->CurrentRequest, STATUS_TIMEOUT, 0);
                }
            }
            break;
        }

        case WAIT_OBJECT_0: // socket event
		{
			deviceContext->Stats.totalSocketEvents++;
			networkEvents.lNetworkEvents = 0;
            if (SOCKET_ERROR == WSAEnumNetworkEvents(deviceContext->ClientSocket,
                deviceContext->ClientSocketEvent, &networkEvents)) {
                Trace(TRACE_LEVEL_ERROR, "WSAEnumNetworkEvents error %d",
                    WSAGetLastError());
            }
			if (FD_READ & networkEvents.lNetworkEvents)
			{
				// there is recv data
				Trace(TRACE_LEVEL_VERBOSE, "socket event request %p",
					deviceContext->CurrentRequest);
				deviceContext->Stats.sockReadEvents++;
                /// TBD: read all available data into the read ringbuffer.
			}
            else if (0 == networkEvents.lNetworkEvents) {
                // this is normal.
                Trace(TRACE_LEVEL_VERBOSE, "socket event zero!");
            }
            else {
                Trace(TRACE_LEVEL_INFO, "unexpected socket event %x",
                    networkEvents.lNetworkEvents);
            }
            break;

		}

        case WAIT_OBJECT_0 + 1: // thread event: terminate.
            Trace(TRACE_LEVEL_ERROR, "thread terminate event.");
            CompleteCurrentRequest(deviceContext, STATUS_CANCELLED);
            InterlockedDecrement(&deviceContext->ClientThreadActive);
            return 0;

        case WAIT_OBJECT_0 + 2: // read queue event.
            deviceContext->Stats.readQueueEvents++;
            break;

        case WAIT_OBJECT_0 +3: // cancel event.
            if (deviceContext->CurrentRequest) {
                Trace(TRACE_LEVEL_INFO, "cancel event.");
                CompleteCurrentRequest(deviceContext, STATUS_CANCELLED);
            }
            break;

        case WAIT_OBJECT_0 + 4: // interval timer event.
            if (deviceContext->CurrentRequest) {
                PREQUEST_CONTEXT requestContext = GetRequestContext(deviceContext->CurrentRequest);
                Trace(TRACE_LEVEL_INFO, "interval timer event. bytes read: %d",
                    requestContext->Information);

                deviceContext->Stats.intervalTimerEvents++;

                if (requestContext->Information && 
                    (deviceContext->BytesFromLastRead == 0)) {
                    // timer doesn't start until at least one byte is read.

                    CompleteCurrentRequestWithInformation(deviceContext,
                        deviceContext->CurrentRequest, STATUS_SUCCESS,
                        requestContext->Information);
                }
            }
            break;

        case WAIT_OBJECT_0 + 5: // total timer event.
            if (deviceContext->CurrentRequest) {
                PREQUEST_CONTEXT requestContext = GetRequestContext(deviceContext->CurrentRequest);
                Trace(TRACE_LEVEL_INFO, "total timer event.");

                deviceContext->Stats.totalTimerEvents++;

                CompleteCurrentRequestWithInformation(deviceContext,
                    deviceContext->CurrentRequest, STATUS_CANCELLED,
                    requestContext->Information);
            }
            break;

        case WSA_WAIT_FAILED:
        {
            //
            // F11: the wait itself failed (an invalid handle in the wait array,
            // or a broken object). Never spin on it, and never leave the
            // in-flight read pending: fail it and everything queued behind it
            // with a named status, then leave the loop. "A read that hangs for
            // ever" is the bug this card exists to delete.
            //
            DWORD waitError = WSAGetLastError();
            Trace(TRACE_LEVEL_ERROR,
                "WSAWaitForMultipleEvents failed: %#x; failing the read path", waitError);
            CompleteCurrentRequest(deviceContext, STATUS_CONNECTION_ABORTED);
            QueueCancelPendingReads(deviceContext, NULL, "wait failed");
            deviceContext->TransportState = HTS_VSP_TRANSPORT_NONE;
            waitFailed = true;
            break;
        }

        case WSA_WAIT_IO_COMPLETION: // io completion interrupted the wait. retry.
            Trace(TRACE_LEVEL_ERROR, "wait io completion event.");
            break;

        default: // wtf event.
            break;
        }
    }

    //
    // Leaving the loop: the peer is gone (service mode), the re-connect budget
    // is spent, or the thread was told to stop. Never leave a request owned by
    // a thread that is exiting.
    //
    CompleteCurrentRequest(deviceContext, STATUS_CANCELLED);
    InterlockedDecrement(&deviceContext->ClientThreadActive);
    return 0;
}
DWORD ServiceThread(PVOID context)
{
    PQUEUE_CONTEXT queueContext = (PQUEUE_CONTEXT)context;
    PDEVICE_CONTEXT deviceContext = queueContext->DeviceContext;
    int result;

    HANDLE eventArray[3] = {
        deviceContext->ServiceSocketEvent, // service socket accept event 
        deviceContext->ThreadEvent,        //  terminate
        NULL
    };
    //
    // loop until terminated.
    //
    while (!deviceContext->TerminateThread)
    {
        WSANETWORKEVENTS networkEvents;
        DWORD nEvents = eventArray[2] ? 3 : 2;

        DWORD eventIndex = WSAWaitForMultipleEvents(nEvents, eventArray,
            false, INFINITE, true);

        switch (eventIndex) {
        case WAIT_OBJECT_0:     // socket event
        {
            // only accept one connection at a time.
            if (deviceContext->ClientSocket == INVALID_SOCKET) {
                // reset the event only if we are going to do an accept.
                WSAEnumNetworkEvents(deviceContext->ServiceSocket,
                    deviceContext->ServiceSocketEvent, &networkEvents);

                deviceContext->ClientSocket = accept(deviceContext->ServiceSocket, NULL, 0);
                if (deviceContext->ClientSocket == INVALID_SOCKET) {
                    Trace(TRACE_LEVEL_ERROR, "accept failure %#x",
                        WSAGetLastError());
                    break;
                }

                result = WSAEventSelect(deviceContext->ClientSocket,
                    deviceContext->ClientSocketEvent,
                    FD_READ);
                if (result == SOCKET_ERROR) {
                    Trace(TRACE_LEVEL_ERROR, "WSAEventSelect error % #x",
                        WSAGetLastError());
                    closesocket(deviceContext->ClientSocket);
                    deviceContext->ClientSocket = INVALID_SOCKET;
                    break;
                }
                deviceContext->ClientThreadHandle = CreateThread(NULL, 0, ClientThread, queueContext, 0, NULL);
                if (deviceContext->ClientThreadHandle == NULL) {
                    result = GetLastError();
                    Trace(TRACE_LEVEL_ERROR, "CreateThread error: %#x",
                        result);
                    WSAEventSelect(deviceContext->ClientSocket,
                        deviceContext->ClientSocketEvent,
                        0);
                    closesocket(deviceContext->ClientSocket);
                    deviceContext->ClientSocket = INVALID_SOCKET;
                    break;
                }
                eventArray[2] = deviceContext->ClientThreadHandle;
            }
            break;
        }
        case WAIT_OBJECT_0 + 1:  //  terminate
            return 0;

        case WAIT_OBJECT_0 + 2: // client thread exited: the peer is gone
        {
            //
            // F8 (second half): with the old code the dead thread handle stayed
            // in eventArray and ClientSocket stayed valid, so the accept loop
            // either spun on the signalled handle or refused to accept again.
            // Clear both and go back to waiting for the next peer.
            //
            if (deviceContext->ClientThreadHandle != NULL) {
                CloseHandle(deviceContext->ClientThreadHandle);
                deviceContext->ClientThreadHandle = NULL;
            }
            if (deviceContext->ClientSocket != INVALID_SOCKET) {
                WSAEventSelect(deviceContext->ClientSocket,
                    deviceContext->ClientSocketEvent,
                    0);
                closesocket(deviceContext->ClientSocket);
                deviceContext->ClientSocket = INVALID_SOCKET;
            }
            eventArray[2] = NULL;
            Trace(TRACE_LEVEL_ERROR,
                "client read thread finished; back to accept (state %ld)",
                (long)deviceContext->TransportState);
            break;
        }
        case WSA_WAIT_FAILED: // the accept wait is broken: stop instead of spinning
            Trace(TRACE_LEVEL_ERROR,
                "ServiceThread: WSAWaitForMultipleEvents failed %#x; leaving the accept loop",
                WSAGetLastError());
            return 0;

        case WSA_WAIT_IO_COMPLETION: // io completion interrupted the wait. retry.
            break;
        default:
            break;
        }
    }
    return 0;
}

void stopThread(PDEVICE_CONTEXT deviceContext)
{
    TerminateThread(deviceContext->ThreadHandle, 0);
    CloseHandle(deviceContext->ThreadHandle);
    deviceContext->ThreadHandle = 0;
}

void cleanupSocket(PDEVICE_CONTEXT deviceContext)
{
    WSAEventSelect(deviceContext->ClientSocket,
        deviceContext->ClientSocketEvent,
        0);
    closesocket(deviceContext->ClientSocket);
    deviceContext->ClientSocket = INVALID_SOCKET;
}


NTSTATUS
ConfigureClient(PHTS_VSP_CONFIG vspConfig, PQUEUE_CONTEXT queueContext)
{
    PDEVICE_CONTEXT deviceContext = queueContext->DeviceContext;

    //
    // Tears the old transport down and, with it, every request left pending on
    // it (F9). A re-configure therefore starts from an empty queue.
    //
    CleanupNetwork(deviceContext);

    //
    // Save the target: it is what ReconnectClient() dials after a peer close.
    //
    deviceContext->Config = *vspConfig;
    deviceContext->TransportState = HTS_VSP_TRANSPORT_CLIENT_DOWN;

    //
    // F11: recreate any thread primitive a previous teardown closed. Without
    // this a configure after `vspControl --stop` dialled out, wrote, and then
    // handed ClientThread a NULL handle in its wait array -- no socket event
    // was ever seen again and reads were dequeued for ever.
    //
    {
        NTSTATUS primitives = EnsureThreadPrimitives(deviceContext);
        if (!NT_SUCCESS(primitives)) {
            Trace(TRACE_LEVEL_ERROR,
                "client configure: thread primitives unavailable %#x; no transport", primitives);
            deviceContext->TransportState = HTS_VSP_TRANSPORT_NONE;
            return primitives;
        }
    }

    if (!ConnectClientSocket(deviceContext)) {
        deviceContext->TransportState = HTS_VSP_TRANSPORT_NONE;
        Trace(TRACE_LEVEL_ERROR,
            "client configure failed: no transport, reads will fail fast");
        return STATUS_UNSUCCESSFUL;
    }

    deviceContext->TransportState = HTS_VSP_TRANSPORT_CLIENT_UP;

    resetThreadState(deviceContext);
    deviceContext->ThreadHandle = CreateThread(NULL, 0, ClientThread, queueContext, 0, NULL);
    if (deviceContext->ThreadHandle == NULL) {
        UINT32 result = GetLastError();
        Trace(TRACE_LEVEL_ERROR, "CreateThread error: %#x", result);
        cleanupSocket(deviceContext);
        deviceContext->TransportState = HTS_VSP_TRANSPORT_NONE;
        return STATUS_UNSUCCESSFUL;
    }

    Trace(TRACE_LEVEL_INFO, "client thread is ready.");
    return STATUS_SUCCESS;
}




NTSTATUS
ConfigureService(PHTS_VSP_CONFIG vspConfig, PQUEUE_CONTEXT queueContext)
{
    PDEVICE_CONTEXT deviceContext = queueContext->DeviceContext;

    CleanupNetwork(deviceContext);

    deviceContext->Config = *vspConfig;
    deviceContext->TransportState = HTS_VSP_TRANSPORT_NONE;

    //
    // F11: same guard as ConfigureClient -- the accept loop waits on the same
    // primitives and must never be handed a NULL handle.
    //
    {
        NTSTATUS primitives = EnsureThreadPrimitives(deviceContext);
        if (!NT_SUCCESS(primitives)) {
            Trace(TRACE_LEVEL_ERROR,
                "service configure: thread primitives unavailable %#x", primitives);
            return primitives;
        }
    }

    //
    // ConfigureService() never created its listening socket: ServiceSocket is
    // INVALID_SOCKET from DeviceConfigure() on, so bind() always failed and
    // service mode could not be exercised at all (t_3a240c30).
    //
    {
        UINT32 sockStatus = WinSockCreate(&deviceContext->ServiceSocket);
        if (sockStatus != NO_ERROR) {
            Trace(TRACE_LEVEL_ERROR, "WinSockCreate(service) error: %#x", sockStatus);
            return STATUS_UNSUCCESSFUL;
        }
    }

    sockaddr_in service;
    service.sin_family = AF_INET;
    service.sin_addr.s_addr = htonl(INADDR_ANY);
    service.sin_port = htons(vspConfig->port);

    int result = bind(deviceContext->ServiceSocket, (sockaddr*)&service, sizeof(service));
    if (result == SOCKET_ERROR) {
        Trace(TRACE_LEVEL_ERROR, "WSACreateEvent error: %#x",
            WSAGetLastError());
        goto cleanup;

    }
    result = listen(deviceContext->ServiceSocket, 2);
    if (result == SOCKET_ERROR) {
        Trace(TRACE_LEVEL_ERROR, "WSACreateEvent error: %#x",
            WSAGetLastError());
        goto cleanup;

    }
    result = WSAEventSelect(deviceContext->ServiceSocket,
        deviceContext->ServiceSocketEvent,
        FD_ACCEPT);
    if (result == SOCKET_ERROR) {
        Trace(TRACE_LEVEL_ERROR, "WSAEventSelect error: %#x",
            WSAGetLastError());
        goto cleanup;

    }
    resetThreadState(deviceContext);
    deviceContext->ThreadHandle = CreateThread(NULL, 0, ServiceThread, queueContext, 0, NULL);
    if (deviceContext->ThreadHandle == NULL) {
        result = GetLastError();
        Trace(TRACE_LEVEL_ERROR, "CreateThread error: %#x",
            result);
        goto cleanup;
    }

    deviceContext->TransportState = HTS_VSP_TRANSPORT_SERVICE;

cleanup:
    if (result != NO_ERROR) {

        if (deviceContext->ServiceSocket != INVALID_SOCKET) {
            WSAEventSelect(deviceContext->ServiceSocket,
                deviceContext->ServiceSocketEvent,
                0);
            closesocket(deviceContext->ServiceSocket);
            deviceContext->ServiceSocket = INVALID_SOCKET;
        }

        if (deviceContext->ClientSocket != INVALID_SOCKET) {
            WSAEventSelect(deviceContext->ClientSocket,
                deviceContext->ClientSocketEvent,
                0);
            closesocket(deviceContext->ClientSocket);
            deviceContext->ClientSocket = INVALID_SOCKET;
        }

        if (deviceContext->ThreadHandle) {
            TerminateThread(deviceContext->ThreadHandle, 0);
            CloseHandle(deviceContext->ThreadHandle);
            deviceContext->ThreadHandle = 0;
        }
    }

    Trace(TRACE_LEVEL_INFO, "service thread is ready.");

    return result == NO_ERROR ? STATUS_SUCCESS : STATUS_UNSUCCESSFUL;
}




