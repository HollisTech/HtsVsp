/*
 * probe-read.exe -- native Win32 probe for the HtsVsp TCP->COM read path.
 *
 * Matches the WinDbg open sequence (CreateFile overlapped, SetupComm,
 * GetCommState/SetCommState, SetCommTimeouts) and then issues reads with a
 * real, unmanaged OVERLAPPED so completion is observed the way a native
 * client observes it -- not through a marshalled .NET copy of the struct.
 *
 * The driver connects OUT to a TCP listener (client mode), so this process is
 * both the TCP peer and the COM client:
 *
 *   1. listen on 127.0.0.1:<port>
 *   2. CreateFile \\.\COMx, overlapped
 *   3. IOCTL_HTSVSP_CONFIGURE (client mode -> 127.0.0.1:<port>)
 *   4. accept the driver connection
 *   5. run read scenarios, printing ReadFile / WaitForSingleObject /
 *      GetOverlappedResult and IOCTL_HTSVSP_REPORT counters before and after
 *
 * Exit code = number of failed scenarios (0 = read path works end to end).
 */
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <stdbool.h>
#ifndef FILE_DEVICE_SERIAL_PORT
#define FILE_DEVICE_SERIAL_PORT 0x0000001b
#endif
#ifndef __cplusplus
/* inc/htsvsp.h is C++-only: it declares `struct HTS_VSP_CONFIG {...}` and then
 * uses the bare tag name, which C does not promote to a type. Pre-typedef the
 * incomplete types so the header's definitions complete them. */
typedef struct HTS_VSP_CONFIG HTS_VSP_CONFIG;
typedef struct HTS_VSP_REPORT HTS_VSP_REPORT;
#endif
#include "htsvsp.h"

#pragma comment(lib, "ws2_32.lib")

static HANDLE g_com = INVALID_HANDLE_VALUE;
static SOCKET g_peer = INVALID_SOCKET;
static int    g_fail = 0;
static int    g_scen = 0;

static void report(const char *when)
{
    HTS_VSP_REPORT r;
    DWORD n = 0;
    memset(&r, 0, sizeof(r));
    if (g_com == INVALID_HANDLE_VALUE) { printf("REPORT %s: no handle\n", when); return; }
    if (!DeviceIoControl(g_com, IOCTL_HTSVSP_REPORT, NULL, 0, &r, sizeof(r), &n, NULL)) {
        printf("REPORT %s: DeviceIoControl failed err=%lu\n", when, GetLastError());
        return;
    }
    printf("REPORT %s: wr=%lld rd=%lld sockEv=%lld rdSockEv=%lld recvData=%lld "
           "qEv=%lld dequeued=%lld waitTo=%lld intEv=%lld totEv=%lld units=%lu trace=%lu\n",
           when, (long long)r.bytesWritten, (long long)r.bytesRead,
           (long long)r.totalSocketEvents, (long long)r.sockReadEvents,
           (long long)r.sockRecvData, (long long)r.readQueueEvents,
           (long long)r.readDequeue, (long long)r.waitTimeouts,
           (long long)r.intervalTimerEvents, (long long)r.totalTimerEvents,
           (unsigned long)r.waitUnits, (unsigned long)r.traceLevel);
    fflush(stdout);
}

static void peer_send(const void *data, int len)
{
    int sent = 0;
    while (sent < len) {
        int n = send(g_peer, (const char *)data + sent, len - sent, 0);
        if (n <= 0) { printf("  peer_send failed err=%d\n", WSAGetLastError()); return; }
        sent += n;
    }
    printf("  peer sent %d bytes\n", sent);
    fflush(stdout);
}

/* One overlapped read. peer_data==NULL -> send nothing.
 * Returns 1 if the read completed (any status), 0 if it never did. */
static int do_read(const char *label, int ask, const char *peer_data,
                   int peer_delay_ms, int wait_ms, int expect_bytes)
{
    OVERLAPPED ov;
    unsigned char buf[512];
    DWORD got = 0, err, w;
    BOOL ok;

    g_scen++;
    memset(&ov, 0, sizeof(ov));
    memset(buf, 0xcc, sizeof(buf));
    ov.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!ov.hEvent) { printf("SCEN %s: CreateEvent failed\n", label); g_fail++; return 0; }

    printf("--- SCEN %s: ask=%d wait=%dms peer=%s ---\n", label, ask, wait_ms,
           peer_data ? "yes" : "no");
    report("before");

    ResetEvent(ov.hEvent);
    ok = ReadFile(g_com, buf, (DWORD)ask, NULL, &ov);
    err = GetLastError();
    printf("SCEN %s: ReadFile ret=%d err=%lu\n", label, ok, err);
    fflush(stdout);

    if (peer_data) {
        Sleep(peer_delay_ms);
        peer_send(peer_data, (int)strlen(peer_data));
    }

    w = WaitForSingleObject(ov.hEvent, (DWORD)wait_ms);
    got = 0;
    BOOL completed;
    {
        BOOL g = GetOverlappedResult(g_com, &ov, &got, FALSE);
        DWORD ge = GetLastError();
        printf("SCEN %s: waitEvent=%lu goResult=%d got=%lu goErr=%lu\n",
               label, w, g, got, ge);
        printf("SCEN %s: buffer='%.*s'\n", label, (int)got,
               got ? (char *)buf : "");
        /* "completed" is what matters: either the IRP's event signaled or
         * GetOverlappedResult stopped saying IO_INCOMPLETE. A failed status
         * with 0 bytes (e.g. STATUS_TIMEOUT) still counts as completed. */
        completed = (w == WAIT_OBJECT_0) || g;
    }
    report("after");

    if (!completed) {
        printf("SCEN %s: FAIL (request never completed: never dequeued or never serviced)\n", label);
        g_fail++;
    } else if (expect_bytes >= 0 && (int)got != expect_bytes) {
        printf("SCEN %s: FAIL (completed but got %lu, expected %d)\n", label, got, expect_bytes);
        g_fail++;
    } else {
        printf("SCEN %s: OK (completed, got %lu)\n", label, got);
    }

    /* always drain: a request left pending in the manual queue would swallow
     * every later read. */
    if (w == WAIT_TIMEOUT) {
        printf("SCEN %s: cancelling the stuck request\n", label);
        CancelIo(g_com);
        WaitForSingleObject(ov.hEvent, 3000);
        {
            BOOL g = GetOverlappedResult(g_com, &ov, &got, FALSE);
            printf("SCEN %s: after cancel goResult=%d got=%lu err=%lu\n",
                   label, g, got, GetLastError());
        }
    }
    CloseHandle(ov.hEvent);
    fflush(stdout);
    return 1;
}

int main(int argc, char **argv)
{
    const char *comName = (argc > 1) ? argv[1] : "\\\\.\\COM3";
    int listenPort = (argc > 2) ? atoi(argv[2]) : 7402;
    WSADATA wsa;
    SOCKET ls = INVALID_SOCKET;
    struct sockaddr_in sa;
    HTS_VSP_CONFIG cfg;
    DWORD n = 0;
    int i;

    setvbuf(stdout, NULL, _IONBF, 0);
    printf("probe-read: com=%s port=%d\n", comName, listenPort);

    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) { printf("WSAStartup failed\n"); return 90; }

    /* 1. listener (the driver dials out to it) */
    ls = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (ls == INVALID_SOCKET) { printf("listener socket failed %d\n", WSAGetLastError()); return 91; }
    memset(&sa, 0, sizeof(sa));
    sa.sin_family = AF_INET;
    sa.sin_port = htons((u_short)listenPort);
    sa.sin_addr.s_addr = inet_addr("127.0.0.1");
    if (bind(ls, (struct sockaddr *)&sa, sizeof(sa)) != 0) {
        printf("bind failed %d\n", WSAGetLastError()); return 92;
    }
    listen(ls, 1);
    printf("listening on 127.0.0.1:%d\n", listenPort);

    /* 2. open the port the way WinDbg does */
    g_com = CreateFileA(comName, GENERIC_READ | GENERIC_WRITE, 0, NULL,
                        OPEN_EXISTING, FILE_FLAG_OVERLAPPED, NULL);
    if (g_com == INVALID_HANDLE_VALUE) {
        printf("CreateFile %s failed err=%lu\n", comName, GetLastError());
        return 93;
    }
    printf("opened %s handle=%p\n", comName, (void *)g_com);

    {   /* WinDbg issues SetupComm + Get/SetCommState before its first read */
        DCB dcb;
        COMMTIMEOUTS ct;
        memset(&dcb, 0, sizeof(dcb));
        dcb.DCBlength = sizeof(dcb);
        printf("SetupComm ret=%d err=%lu\n", SetupComm(g_com, 4096, 4096), GetLastError());
        if (GetCommState(g_com, &dcb)) {
            dcb.BaudRate = 115200;
            dcb.ByteSize = 8;
            dcb.Parity = NOPARITY;
            dcb.StopBits = ONESTOPBIT;
            dcb.fBinary = TRUE;
            printf("SetCommState ret=%d err=%lu\n", SetCommState(g_com, &dcb), GetLastError());
        } else {
            printf("GetCommState failed err=%lu\n", GetLastError());
        }
        memset(&ct, 0, sizeof(ct));
        printf("SetCommTimeouts(zero) ret=%d err=%lu\n",
               SetCommTimeouts(g_com, &ct), GetLastError());
    }

    /* 3. tell the driver to dial our listener */
    memset(&cfg, 0, sizeof(cfg));
    cfg.clientMode = true;
    cfg.port = (USHORT)listenPort;
    strcpy_s(cfg.address, sizeof(cfg.address), "127.0.0.1");
    if (!DeviceIoControl(g_com, IOCTL_HTSVSP_CONFIGURE, &cfg, sizeof(cfg),
                         NULL, 0, &n, NULL)) {
        printf("IOCTL_HTSVSP_CONFIGURE failed err=%lu\n", GetLastError());
        return 94;
    }
    printf("driver configured as client -> 127.0.0.1:%d\n", listenPort);

    /* 4. accept the driver's connection */
    {
        fd_set rs;
        struct timeval tv;
        int tries;
        for (tries = 0; tries < 100; tries++) {
            FD_ZERO(&rs); FD_SET(ls, &rs);
            tv.tv_sec = 0; tv.tv_usec = 200000;
            if (select(0, &rs, NULL, NULL, &tv) > 0) break;
        }
        g_peer = accept(ls, NULL, NULL);
        if (g_peer == INVALID_SOCKET) {
            printf("accept failed %d (driver never connected)\n", WSAGetLastError());
            return 95;
        }
    }
    printf("accepted driver connection\n");
    {   /* small send timeout so a dead peer cannot hang the probe */
        int to = 3000;
        setsockopt(g_peer, SOL_SOCKET, SO_SNDTIMEO, (char *)&to, sizeof(to));
    }

    /* 5. COM -> TCP sanity: proves the write path and the connection */
    {
        const char *up = "PROBE-UP-0123456789";
        OVERLAPPED wov;
        memset(&wov, 0, sizeof(wov));
        if (WriteFile(g_com, up, (DWORD)strlen(up), NULL, &wov)) {
            printf("WriteFile completed inline\n");
        } else {
            DWORD we = GetLastError();
            DWORD done = 0;
            printf("WriteFile ret=0 err=%lu (997 = pending, expected on an overlapped handle)\n", we);
            if (we == ERROR_IO_PENDING) {
                if (GetOverlappedResult(g_com, &wov, &done, TRUE)) {
                    printf("WriteFile completed transferred=%lu\n", done);
                } else {
                    printf("WriteFile did not complete err=%lu\n", GetLastError());
                }
            }
        }
    }
    report("after-write");

    /* scenarios ------------------------------------------------------------ */
    /* A: default (all-zero) timeouts, exact-length read. The driver completes
     *    only when NumberNeededForRead reaches 0, so the peer must send exactly
     *    the requested count. */
    do_read("A-exact-len", 19, "PROBE-DOWN-A-123456", 300, 5000, 19);

    /* B: same shape again on the same connection -- catches a one-shot thread. */
    do_read("B-exact-len-again", 12, "PROBE-DOWN-B", 300, 5000, 12);

    /* C: returnWithWhatsPresent (ReadIntervalTimeout=MAXDWORD, totals 0):
     *    a read that asks for more than is sent must complete with the bytes
     *    present. */
    {
        COMMTIMEOUTS ct;
        memset(&ct, 0, sizeof(ct));
        ct.ReadIntervalTimeout = MAXDWORD;
        ct.ReadTotalTimeoutMultiplier = 0;
        ct.ReadTotalTimeoutConstant = 0;
        printf("SetCommTimeouts(whats-present) ret=%d err=%lu\n",
               SetCommTimeouts(g_com, &ct), GetLastError());
    }
    do_read("C-whats-present", 64, "01234", 300, 5000, 5);

    /* D: total timer (ReadIntervalTimeout=MAXDWORD, mult=1, const=300) and no
     *    data at all: must complete STATUS_TIMEOUT after waitUnits*500ms. */
    {
        COMMTIMEOUTS ct;
        memset(&ct, 0, sizeof(ct));
        ct.ReadIntervalTimeout = MAXDWORD;
        ct.ReadTotalTimeoutMultiplier = 1;
        ct.ReadTotalTimeoutConstant = 300;
        printf("SetCommTimeouts(total-timer) ret=%d err=%lu\n",
               SetCommTimeouts(g_com, &ct), GetLastError());
    }
    {
        do_read("D-total-timer", 64, NULL, 0, 4000, 0);
    }

    /* E: interval timer: ReadIntervalTimeout=200, read 64, peer sends one byte
     *    then goes quiet -> completes with 1 byte after the interval. */
    {
        COMMTIMEOUTS ct;
        memset(&ct, 0, sizeof(ct));
        ct.ReadIntervalTimeout = 200;
        printf("SetCommTimeouts(interval) ret=%d err=%lu\n",
               SetCommTimeouts(g_com, &ct), GetLastError());
    }
    do_read("E-interval", 64, "Z", 300, 5000, 1);

    report("final");

    /* teardown */
    closesocket(g_peer);
    closesocket(ls);
    CloseHandle(g_com);
    WSACleanup();
    for (i = 0; i < 1; i++) (void)i;
    printf("probe-read: scenarios run=%d failures=%d\n", g_scen, g_fail);
    return g_fail;
}
