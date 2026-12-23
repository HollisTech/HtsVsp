/*
 * probe-lifecycle.exe -- lifecycle oracle for the HtsVsp read path (t_3a240c30).
 *
 * Covers the two holes that made the read path look broken after any reconnect:
 *
 *   F9  a read whose handle closes is never completed and stays in the manual
 *       ReadQueue for ever, so the next ClientThread consumes the dead request
 *       first. Proven here by a child process that dies with a read pending,
 *       followed by a fresh IOCTL_HTSVSP_CONFIGURE and a read that must
 *       complete with the bytes this process sent.
 *
 *   F8  after the peer closes, nothing restarted the read thread: reads hung
 *       until the application re-issued CONFIGURE. Proven here by closing the
 *       peer mid-stream and requiring that the very next read either completes
 *       (auto re-connect) or fails with a named status within a bounded time --
 *       never a silent forever-pending read -- and that the port serves reads
 *       again once the peer comes back.
 *
 * Native Win32 only: .NET cannot open the device (docs/dut-runbook.md F6), and
 * ReadFile must get a real OVERLAPPED (a marshalled one hides completion).
 *
 * Usage:  probe-lifecycle.exe [\\.\COM3] [firstPort]
 *         probe-lifecycle.exe --child <com> <port>      (internal)
 *
 * Exit code = number of failed scenarios (0 = all good).
 */
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <stdbool.h>

#ifndef FILE_DEVICE_SERIAL_PORT
#define FILE_DEVICE_SERIAL_PORT 0x0000001b
#endif
#ifndef __cplusplus
typedef struct HTS_VSP_CONFIG HTS_VSP_CONFIG;
typedef struct HTS_VSP_REPORT HTS_VSP_REPORT;
#endif
#include "htsvsp.h"

#pragma comment(lib, "ws2_32.lib")

static HANDLE g_com = INVALID_HANDLE_VALUE;
static int    g_fail = 0;
static SOCKET g_peer = INVALID_SOCKET;

/* ------------------------------------------------------------------ */
/* reporting                                                          */
/* ------------------------------------------------------------------ */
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
    printf("REPORT %s: wr=%lld rd=%lld sockEv=%lld recvData=%lld dequeued=%lld "
           "timeouts=%lld peerDisc=%lld reconn=%lld giveup=%lld noTransport=%lld "
           "drains=%lld cleanups=%lld xport=%lld\n",
           when,
           (long long)r.bytesWritten, (long long)r.bytesRead,
           (long long)r.totalSocketEvents, (long long)r.sockRecvData,
           (long long)r.readDequeue, (long long)r.waitTimeouts,
           (long long)r.peerDisconnects, (long long)r.reconnects,
           (long long)r.reconnectGiveUps, (long long)r.readsNoTransport,
           (long long)r.queueDrains, (long long)r.fileCleanups,
           (long long)r.transportState);
    fflush(stdout);
}

/* ------------------------------------------------------------------ */
/* helpers                                                            */
/* ------------------------------------------------------------------ */

static int open_port(const char *com)
{
    HANDLE h = CreateFileA(com, GENERIC_READ | GENERIC_WRITE, 0, NULL,
                           OPEN_EXISTING, FILE_FLAG_OVERLAPPED, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        printf("CreateFile %s failed err=%lu\n", com, GetLastError());
        return 0;
    }
    g_com = h;
    printf("opened %s handle=%p\n", com, (void *)h);
    return 1;
}

static SOCKET listen_local(int port)
{
    SOCKET ls;
    struct sockaddr_in sa;
    ls = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (ls == INVALID_SOCKET) { printf("socket failed %d\n", WSAGetLastError()); return INVALID_SOCKET; }
    memset(&sa, 0, sizeof(sa));
    sa.sin_family = AF_INET;
    sa.sin_port = htons((u_short)port);
    sa.sin_addr.s_addr = inet_addr("127.0.0.1");
    if (bind(ls, (struct sockaddr *)&sa, sizeof(sa)) != 0) {
        printf("bind(%d) failed %d\n", port, WSAGetLastError());
        closesocket(ls);
        return INVALID_SOCKET;
    }
    listen(ls, 2);
    printf("listening on 127.0.0.1:%d\n", port);
    fflush(stdout);
    return ls;
}

static SOCKET accept_with_timeout(SOCKET ls, int ms)
{
    int waited = 0;
    while (waited < ms) {
        fd_set rs;
        struct timeval tv;
        FD_ZERO(&rs); FD_SET(ls, &rs);
        tv.tv_sec = 0; tv.tv_usec = 100000;
        if (select(0, &rs, NULL, NULL, &tv) > 0) {
            SOCKET c = accept(ls, NULL, NULL);
            if (c != INVALID_SOCKET) {
                /* a dead peer must never block this probe on recv */
                int to = 5000;
                setsockopt(c, SOL_SOCKET, SO_RCVTIMEO, (char *)&to, sizeof(to));
                setsockopt(c, SOL_SOCKET, SO_SNDTIMEO, (char *)&to, sizeof(to));
                return c;
            }
        }
        waited += 100;
    }
    return INVALID_SOCKET;
}

/* client-mode CONFIGURE from this handle */
static int configure_client(int port)
{
    HTS_VSP_CONFIG cfg;
    DWORD n = 0;
    memset(&cfg, 0, sizeof(cfg));
    cfg.clientMode = true;
    cfg.port = (USHORT)port;
    strcpy_s(cfg.address, sizeof(cfg.address), "127.0.0.1");
    if (!DeviceIoControl(g_com, IOCTL_HTSVSP_CONFIGURE, &cfg, sizeof(cfg), NULL, 0, &n, NULL)) {
        printf("IOCTL_HTSVSP_CONFIGURE(%d) failed err=%lu\n", port, GetLastError());
        return 0;
    }
    printf("driver configured as client -> 127.0.0.1:%d\n", port);
    fflush(stdout);
    return 1;
}

/*
 * One overlapped read. Returns
 *    1 = completed (got == bytes in *got, err == 0) or failed with *err set
 *    0 = never completed before wait_ms (a hang: the defect this probe hunts)
 */
static int read_once(int ask, int wait_ms, DWORD *got_out, DWORD *err_out)
{
    OVERLAPPED ov;
    unsigned char *buf;
    DWORD got = 0, w;
    BOOL ok, g;
    DWORD ge;

    memset(&ov, 0, sizeof(ov));
    ov.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!ov.hEvent) { printf("  CreateEvent failed\n"); *err_out = 0; *got_out = 0; return 0; }
    buf = (unsigned char *)malloc((size_t)ask);
    if (!buf) { CloseHandle(ov.hEvent); *err_out = 0; *got_out = 0; return 0; }
    memset(buf, 0xcc, (size_t)ask);

    ResetEvent(ov.hEvent);
    ok = ReadFile(g_com, buf, (DWORD)ask, NULL, &ov);
    if (!ok && GetLastError() != ERROR_IO_PENDING) {
        DWORD e = GetLastError();
        printf("  ReadFile failed immediately err=%lu\n", e);
        free(buf); CloseHandle(ov.hEvent);
        *got_out = 0; *err_out = e;
        return 1;
    }

    w = WaitForSingleObject(ov.hEvent, (DWORD)wait_ms);
    got = 0;
    g = GetOverlappedResult(g_com, &ov, &got, FALSE);
    ge = GetLastError();

    if (w == WAIT_TIMEOUT && !g) {
        /* the request is still pending in the driver: cancel so the process can
         * keep using the port, and report the hang. */
        printf("  read never completed in %dms (request still pending)\n", wait_ms);
        CancelIo(g_com);
        WaitForSingleObject(ov.hEvent, 3000);
        free(buf); CloseHandle(ov.hEvent);
        *got_out = 0; *err_out = 0;
        return 0;
    }

    if (g) {
        *got_out = got; *err_out = 0;
        printf("  read completed: got=%lu buffer='%.*s'\n", got, (int)got, (char *)buf);
    } else {
        *got_out = got; *err_out = ge;
        printf("  read completed with error: got=%lu err=%lu\n", got, ge);
    }
    free(buf);
    CloseHandle(ov.hEvent);
    return 1;
}

static int write_bytes(const char *data, int len)
{
    OVERLAPPED wov;
    DWORD done = 0;
    memset(&wov, 0, sizeof(wov));
    wov.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (WriteFile(g_com, data, (DWORD)len, NULL, &wov)) {
        printf("  write completed inline (%d bytes)\n", len);
        CloseHandle(wov.hEvent);
        return 1;
    }
    if (GetLastError() == ERROR_IO_PENDING) {
        if (GetOverlappedResult(g_com, &wov, &done, TRUE)) {
            printf("  write completed transferred=%lu\n", done);
            CloseHandle(wov.hEvent);
            return (int)done;
        }
        printf("  write did not complete err=%lu\n", GetLastError());
    } else {
        printf("  write failed err=%lu\n", GetLastError());
    }
    CloseHandle(wov.hEvent);
    return 0;
}

/* re-accept loop: the driver re-dials our listener after a disconnect */
typedef struct _ACCEPTOR {
    SOCKET   ls;
    volatile LONG stop;
    volatile LONG sends;
    SOCKET   conn;
} ACCEPTOR;

static DWORD WINAPI acceptor_thread(LPVOID param)
{
    ACCEPTOR *a = (ACCEPTOR *)param;
    const char *payload = "RECOVERED-0123456789";   /* 20 bytes */

    while (!a->stop) {
        SOCKET c = accept_with_timeout(a->ls, 200);
        if (c == INVALID_SOCKET) continue;
        printf("  acceptor: driver re-connected\n");
        if (a->conn != INVALID_SOCKET) closesocket(a->conn);
        a->conn = c;
        if (send(c, payload, 20, 0) == 20) {
            InterlockedIncrement(&a->sends);
            printf("  acceptor: sent 20 bytes ('%s')\n", payload);
        } else {
            printf("  acceptor: send failed %d\n", WSAGetLastError());
        }
        fflush(stdout);
    }
    return 0;
}

/* ------------------------------------------------------------------ */
/* child mode: die with a read pending                                */
/* ------------------------------------------------------------------ */
static int child_main(const char *com, int port)
{
    WSADATA wsa;
    SOCKET ls, c;
    OVERLAPPED ov;
    unsigned char buf[64];

    setvbuf(stdout, NULL, _IONBF, 0);
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return 90;
    ls = listen_local(port);
    if (ls == INVALID_SOCKET) return 91;

    if (!open_port(com)) return 92;
    if (!configure_client(port)) return 93;

    c = accept_with_timeout(ls, 5000);
    if (c == INVALID_SOCKET) { printf("child: driver never connected\n"); fflush(stdout); return 94; }
    printf("child: accepted driver connection\n");

    memset(&ov, 0, sizeof(ov));
    ov.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    memset(buf, 0, sizeof(buf));
    if (ReadFile(g_com, buf, 64, NULL, &ov)) {
        printf("child: read completed inline?!\n");
    } else if (GetLastError() == ERROR_IO_PENDING) {
        printf("child: read pending (64 bytes, no data)\n");
    } else {
        printf("child: read failed err=%lu\n", GetLastError());
    }

    /*
     * Second read: single-reader semantics put it in the driver's manual
     * ReadQueue behind the first, so the F9 drain has something to cancel when
     * this process dies while the first is the thread's in-flight request.
     */
    {
        static OVERLAPPED ov2;
        static unsigned char buf2[64];
        memset(&ov2, 0, sizeof(ov2));
        ov2.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
        memset(buf2, 0, sizeof(buf2));
        if (ReadFile(g_com, buf2, 64, NULL, &ov2)) {
            printf("child: second read completed inline?!\n");
        } else if (GetLastError() == ERROR_IO_PENDING) {
            printf("child: second read queued behind the first\n");
        } else {
            printf("child: second read failed err=%lu\n", GetLastError());
        }
    }
    fflush(stdout);
    Sleep(400);
    printf("child: terminating with the read still pending\n");
    fflush(stdout);
    Sleep(200);
    TerminateProcess(GetCurrentProcess(), 7);
    return 7;
}

/* ------------------------------------------------------------------ */
/* parent                                                             */
/* ------------------------------------------------------------------ */
int main(int argc, char **argv)
{
    WSADATA wsa;
    SOCKET ls;
    HTS_VSP_REPORT before, after;
    char self[MAX_PATH];
    DWORD n = 0, got = 0, err = 0;
    int basePort, i;

    if (argc >= 4 && strcmp(argv[1], "--child") == 0) {
        return child_main(argv[2], atoi(argv[3]));
    }

    setvbuf(stdout, NULL, _IONBF, 0);
    {
        const char *com = (argc > 1) ? argv[1] : "\\\\.\\COM3";
        basePort = (argc > 2) ? atoi(argv[2]) : 7501;

        printf("probe-lifecycle: com=%s firstPort=%d\n", com, basePort);
        if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) { printf("WSAStartup failed\n"); return 90; }

        /* ============================ L0 ============================= */
        printf("\n=== L0: open + configure + write control (write path must keep working) ===\n");
        ls = listen_local(basePort);
        if (ls == INVALID_SOCKET) return 91;
        if (!open_port(com)) return 92;
        if (!configure_client(basePort)) { printf("L0: FAIL configure\n"); g_fail++; }
        g_peer = accept_with_timeout(ls, 5000);
        if (g_peer == INVALID_SOCKET) { printf("L0: FAIL driver never connected\n"); g_fail++; }
        else printf("accepted driver connection\n");
        report("L0");

        {
            const char *up = "LIFE-UP-0123456789";
            int sent = write_bytes(up, (int)strlen(up));
            char rx[64];
            int r = recv(g_peer, rx, sizeof(rx), 0);
            if (sent > 0 && r == (int)strlen(up) && memcmp(rx, up, (size_t)r) == 0) {
                printf("L0: OK write path (%d bytes arrived byte-identical)\n", r);
            } else {
                printf("L0: FAIL write path sent=%d recv=%d\n", sent, r);
                g_fail++;
            }
        }

        /* ============================ L1 ============================= */
        printf("\n=== L1 (F9): process dies with a read pending, then a fresh CONFIGURE + read ===\n");
        if (DeviceIoControl(g_com, IOCTL_HTSVSP_REPORT, NULL, 0, &before, sizeof(before), &n, NULL)) {
            printf("L1: counters before child\n");
        }
        report("L1-before");

        {
            char cmd[512];
            STARTUPINFOA si;
            PROCESS_INFORMATION pi;
            DWORD childExit = 0;
            GetModuleFileNameA(NULL, self, sizeof(self));
            _snprintf_s(cmd, sizeof(cmd), _TRUNCATE, "\"%s\" --child %s %d", self, com, basePort + 1);
            memset(&si, 0, sizeof(si));
            si.cb = sizeof(si);
            memset(&pi, 0, sizeof(pi));
            printf("L1: spawning %s\n", cmd);
            if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
                printf("L1: FAIL CreateProcess err=%lu\n", GetLastError());
                g_fail++;
            } else {
                WaitForSingleObject(pi.hProcess, 20000);
                GetExitCodeProcess(pi.hProcess, &childExit);
                printf("L1: child exited with %lu\n", childExit);
                CloseHandle(pi.hThread);
                CloseHandle(pi.hProcess);
                /* the child's handle is closed by the kernel -> EvtFileCleanup */
                Sleep(800);
                report("L1-after-child-death");
                if (DeviceIoControl(g_com, IOCTL_HTSVSP_REPORT, NULL, 0, &after, sizeof(after), &n, NULL)) {
                    printf("L1: fileCleanups %lld -> %lld, queueDrains %lld -> %lld\n",
                           (long long)before.fileCleanups, (long long)after.fileCleanups,
                           (long long)before.queueDrains, (long long)after.queueDrains);
                    if (after.fileCleanups <= before.fileCleanups) {
                        printf("L1: FAIL no file cleanup was reported for the dead handle\n");
                        g_fail++;
                    }
                    /*
                     * The child left a second read in the manual ReadQueue. With
                     * a live read thread that one is picked up by the thread as
                     * soon as the in-flight request is cancelled, so it shows up
                     * as a de-queue rather than a drain; the drain itself is
                     * asserted in L4 (transport stop with two requests
                     * outstanding). What matters here is that neither dead
                     * request is left behind to poison the next read.
                     */
                    printf("L1: info: queueDrains %lld -> %lld, readDequeue %lld -> %lld\n",
                           (long long)before.queueDrains, (long long)after.queueDrains,
                           (long long)before.readDequeue, (long long)after.readDequeue);
                }
            }
        }

        /* fresh CONFIGURE to a new port and one read: a stale request would be
         * dequeued first and this read would never be serviced. */
        if (g_peer != INVALID_SOCKET) { closesocket(g_peer); g_peer = INVALID_SOCKET; }
        closesocket(ls);
        ls = listen_local(basePort + 2);
        if (ls == INVALID_SOCKET) { printf("L1: FAIL listener\n"); g_fail++; }
        if (!configure_client(basePort + 2)) { printf("L1: FAIL re-configure\n"); g_fail++; }
        g_peer = accept_with_timeout(ls, 12000);
        if (g_peer == INVALID_SOCKET) {
            printf("L1: FAIL driver did not reconnect after CONFIGURE\n");
            g_fail++;
        } else {
            report("L1-after-reconfigure");
            /* the peer must send exactly what the read asks for: with all-zero
             * COMMTIMEOUTS the driver completes only when the full length is in */
            {
                const char *down = "LIFE-FRESH-12345678";    /* 19 bytes */
                Sleep(200);
                if (send(g_peer, down, 19, 0) != 19) {
                    printf("L1: FAIL could not send to the driver (err=%d)\n", WSAGetLastError());
                    g_fail++;
                } else {
                    printf("L1: peer sent 19 bytes '%s'\n", down);
                }
            }
            if (!read_once(19, 6000, &got, &err) || got != 19) {
                printf("L1: FAIL fresh read after the dead one (got=%lu err=%lu)\n", got, err);
                g_fail++;
            } else {
                printf("L1: OK fresh CONFIGURE + read completed after a killed read\n");
            }
        }

        /* ============================ L2 ============================= */
        printf("\n=== L2 (F8): peer closes mid-stream; the next read must not hang ===\n");
        {
            /* one healthy read first */
            const char *d = "LIFE-DOWN-A-123456";     /* 18 */
            send(g_peer, d, 18, 0);
            if (!read_once(18, 5000, &got, &err) || got != 18) {
                printf("L2: FAIL control read before the disconnect (got=%lu err=%lu)\n", got, err);
                g_fail++;
            }
        }

        report("L2-before-disconnect");
        printf("L2: closing the peer connection (connected socket only, listener stays)\n");
        closesocket(g_peer);
        g_peer = INVALID_SOCKET;

        {
            /* the driver can only observe the close while it is servicing a read */
            int completed = 0;
            DWORD firstErr = 0;
            printf("L2: first read after the peer close (bounded at 6s)\n");
            completed = read_once(16, 6000, &got, &err);
            if (!completed) {
                printf("L2: FAIL read hung after the peer closed (silent forever-pending)\n");
                g_fail++;
            } else {
                firstErr = err;
                if (got > 0) printf("L2: OK read completed with %lu byte(s) -- transport recovered during the read\n", got);
                else printf("L2: OK read failed fast with err=%lu (named status, bounded time)\n", firstErr);
            }
            report("L2-after-first-read");

            /* the port must serve reads again once the peer is back: the acceptor
             * thread keeps the listener open and sends 20 bytes per connection */
            {
                ACCEPTOR acc;
                HANDLE th;
                int recovered = 0;
                memset(&acc, 0, sizeof(acc));
                acc.ls = ls;
                acc.conn = INVALID_SOCKET;
                th = CreateThread(NULL, 0, acceptor_thread, &acc, 0, NULL);
                for (i = 0; i < 20 && !recovered; i++) {
                    DWORD g2 = 0, e2 = 0;
                    printf("L2: recovery read attempt %d\n", i + 1);
                    if (!read_once(20, 2000, &g2, &e2)) {
                        printf("L2: FAIL recovery read hung (attempt %d)\n", i + 1);
                        g_fail++;
                        break;
                    }
                    if (g2 == 20) {
                        recovered = 1;
                        printf("L2: OK port self-healed -- read got the 20 bytes the new peer sent\n");
                    }
                }
                InterlockedExchange(&acc.stop, 1);
                WaitForSingleObject(th, 1000);
                CloseHandle(th);
                if (acc.conn != INVALID_SOCKET) g_peer = acc.conn;
                report("L2-after-recovery");
                if (!recovered) {
                    printf("L2: FAIL the port never served a read again (no auto re-connect)\n");
                    g_fail++;
                }
            }
        }

        /* ============================ L4 ============================= */
        printf("\n=== L4 (F11/F9): stop the transport with two reads outstanding, then a fresh CONFIGURE + read ===\n");
        {
            HTS_VSP_CONFIG stop;
            DWORD n4 = 0;
            OVERLAPPED ovA, ovB;
            unsigned char *bA, *bB;
            HTS_VSP_REPORT rA, rB;
            DWORD wA, wB, gA = 0, gB = 0, eA = 0, eB = 0;
            BOOL pendA = FALSE, pendB = FALSE;

            memset(&ovA, 0, sizeof(ovA));
            memset(&ovB, 0, sizeof(ovB));
            ovA.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
            ovB.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
            bA = (unsigned char *)malloc(64);
            bB = (unsigned char *)malloc(64);
            memset(&rA, 0, sizeof(rA));
            memset(&rB, 0, sizeof(rB));

            /*
             * Two reads on the same handle: the first becomes the read thread's
             * in-flight request, the second sits in the manual ReadQueue. The
             * teardown must complete BOTH (STATUS_CANCELLED) instead of leaving
             * either pending -- that is the F9 drain on the
             * CONFIGURE{closeConnections} edge.
             */
            if (!ReadFile(g_com, bA, 64, NULL, &ovA)) {
                pendA = (GetLastError() == ERROR_IO_PENDING);
            }
            if (!ReadFile(g_com, bB, 64, NULL, &ovB)) {
                pendB = (GetLastError() == ERROR_IO_PENDING);
            }
            printf("L4: reads outstanding: in-flight=%d queued=%d\n", (int)pendA, (int)pendB);
            if (!pendA || !pendB) {
                printf("L4: FAIL both reads must be outstanding before the stop (A=%d B=%d)\n",
                       (int)pendA, (int)pendB);
                g_fail++;
            }

            DeviceIoControl(g_com, IOCTL_HTSVSP_REPORT, NULL, 0, &rA, sizeof(rA), &n4, NULL);

            memset(&stop, 0, sizeof(stop));
            stop.closeConnections = true;
            if (!DeviceIoControl(g_com, IOCTL_HTSVSP_CONFIGURE,
                                 &stop, sizeof(stop), NULL, 0, &n4, NULL)) {
                printf("L4: FAIL closeConnections IOCTL err=%lu\n", GetLastError());
                g_fail++;
            } else {
                printf("L4: transport stopped (closeConnections)\n");
            }
            report("L4-after-stop");

            /*
             * Both reads must be DONE now, with a named error, within a bounded
             * time. A silent forever-pending read is the defect.
             */
            wA = WaitForSingleObject(ovA.hEvent, 6000);
            wB = WaitForSingleObject(ovB.hEvent, 6000);
            if (wA != WAIT_OBJECT_0) {
                printf("L4: FAIL the in-flight read never completed after the stop (wait=%lu)\n", wA);
                g_fail++;
            } else if (!GetOverlappedResult(g_com, &ovA, &gA, FALSE)) {
                eA = GetLastError();
            }
            if (wB != WAIT_OBJECT_0) {
                printf("L4: FAIL the queued read never completed after the stop (wait=%lu)\n", wB);
                g_fail++;
            } else if (!GetOverlappedResult(g_com, &ovB, &gB, FALSE)) {
                eB = GetLastError();
            }
            printf("L4: after stop: in-flight got=%lu err=%lu, queued got=%lu err=%lu\n",
                   gA, eA, gB, eB);

            DeviceIoControl(g_com, IOCTL_HTSVSP_REPORT, NULL, 0, &rB, sizeof(rB), &n4, NULL);
            {
                /*
                 * Only requests that were still *in the queue* are counted as
                 * drains: the in-flight one is completed by the read thread's
                 * own cancel path (STATUS_CANCELLED), which is not a queue
                 * drain. So the F9 drain of ReadQueue shows up as +1 here, and
                 * the "both completed" assertion above covers the in-flight one.
                 */
                long long drained = (long long)rB.queueDrains - (long long)rA.queueDrains;
                printf("L4: queueDrains %lld -> %lld (%lld cancelled by the teardown)\n",
                       (long long)rA.queueDrains, (long long)rB.queueDrains, drained);
                if (drained < 1) {
                    printf("L4: FAIL the teardown did not drain the queued read\n");
                    g_fail++;
                }
            }
            if (wA == WAIT_OBJECT_0 && wB == WAIT_OBJECT_0 && eA == 0 && eB == 0) {
                printf("L4: FAIL both reads completed successfully with no data -- unexpected\n");
                g_fail++;
            }

            free(bA); free(bB);
            CloseHandle(ovA.hEvent); CloseHandle(ovB.hEvent);

            if (g_peer != INVALID_SOCKET) { closesocket(g_peer); g_peer = INVALID_SOCKET; }
            closesocket(ls);
            ls = listen_local(basePort + 3);
            if (ls == INVALID_SOCKET) { printf("L4: FAIL listener\n"); g_fail++; }

            if (!configure_client(basePort + 3)) {
                printf("L4: FAIL configure after stop\n");
                g_fail++;
            } else {
                g_peer = accept_with_timeout(ls, 12000);
                if (g_peer == INVALID_SOCKET) {
                    printf("L4: FAIL driver never dialled out after the stop\n");
                    g_fail++;
                } else {
                    const char *down4 = "LIFE-STOP-123456789";   /* 19 bytes */
                    report("L4-after-reconfigure");
                    Sleep(200);
                    if (send(g_peer, down4, 19, 0) != 19) {
                        printf("L4: FAIL could not send to the driver (err=%d)\n", WSAGetLastError());
                        g_fail++;
                    } else if (!read_once(19, 6000, &got, &err) || got != 19) {
                        printf("L4: FAIL read after the stop never completed (got=%lu err=%lu)\n", got, err);
                        g_fail++;
                    } else {
                        printf("L4: OK read completed after stop + fresh CONFIGURE\n");
                    }
                    report("L4-after-read");
                }
            }
        }

        /* ============================ L3 ============================= */
        printf("\n=== L3: write path control after all of the above ===\n");
        {
            const char *up = "LIFE-UP-FINAL-0123456";
            int sent = write_bytes(up, (int)strlen(up));
            if (sent > 0) printf("L3: OK write path still works (%d bytes)\n", sent);
            else { printf("L3: FAIL write path after lifecycle churn\n"); g_fail++; }
        }

        report("final");

        if (g_peer != INVALID_SOCKET) closesocket(g_peer);
        closesocket(ls);
        if (g_com != INVALID_HANDLE_VALUE) CloseHandle(g_com);
        WSACleanup();
        printf("\nprobe-lifecycle: failures=%d\n", g_fail);
        return g_fail;
    }
}
