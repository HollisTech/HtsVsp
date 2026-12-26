/*
 * service-peer.exe -- the M6 harness: the TCP peer and the COM-port application for server mode.
 *
 * Two modes, both driven by scripts/dut-smoke/payload-m6.ps1:
 *
 *   service-peer.exe flow <comNumber> <tcpPort>
 *       Proves PLAN M6 DoD bullet 1 on the build that is installed:
 *         * the port accepts a TCP peer and hands it to the reader thread (peer -> COM read);
 *         * the application's write reaches that peer (COM write -> peer recv);
 *         * a SECOND peer that connects while the first is active is not served -- the port
 *           reads nothing new for it (one client at a time, as the C++ does), and
 *         * once the first peer disconnects the second one is accepted and its already-sent
 *           bytes are delivered to a pending read.
 *       Every check prints "M6-FLOW-<name> PASS|FAIL ..." and the tool exits with the number
 *       of failed checks.
 *
 *   service-peer.exe hold <comNumber> <tcpPort> <holdMs>
 *       DoD bullet 2's workload: a pending read on the port and (when tcpPort > 0) a connected
 *       peer, held while the payload uninstalls the driver underneath it. It prints
 *       "M6-HOLD-PARKED ..." as soon as both are in place, parks for holdMs, then exits --
 *       normally because the uninstall completed its reads with an error.
 *
 * Why ReadFile/WriteFile and not NtReadFile: M5's review found that NtReadFile/NtWriteFile
 * reject a NULL ByteOffset with STATUS_INVALID_PARAMETER before any driver sees the request
 * (docs/w11test-baseline/2026-12-25/m5/harness-byteoffset-bisect.log). ReadFile takes the
 * offset from OVERLAPPED.Offset and works, which is what probe-read.c has always done.
 *
 * Build: scripts/dut-smoke/build-m6-tools.sh  ->  bin/tools/service-peer.exe
 */

#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <windows.h>
#include <ws2tcpip.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#pragma comment(lib, "ws2_32.lib")

static int g_failed;
static int g_passed;

static void check(const char *name, int ok, const char *fmt, ...)
{
    char detail[512];
    va_list args;
    va_start(args, fmt);
    _vsnprintf_s(detail, sizeof(detail), _TRUNCATE, fmt, args);
    va_end(args);
    printf("M6-FLOW-%s %s %s\n", name, ok ? "PASS" : "FAIL", detail);
    if (ok) {
        g_passed++;
    } else {
        g_failed++;
    }
    fflush(stdout);
}

static HANDLE open_com(int number)
{
    char path[64];
    HANDLE handle;
    COMMTIMEOUTS timeouts;

    sprintf_s(path, sizeof(path), "\\\\.\\COM%d", number);
    handle = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING,
                         FILE_FLAG_OVERLAPPED, NULL);
    if (handle == INVALID_HANDLE_VALUE) {
        printf("M6-FLOW-OPEN FAIL CreateFile(%s) error %lu\n", path, GetLastError());
        g_failed++;
        return INVALID_HANDLE_VALUE;
    }
    /* Long enough that a read parks instead of failing on its own. */
    memset(&timeouts, 0, sizeof(timeouts));
    timeouts.ReadIntervalTimeout = 0;
    timeouts.ReadTotalTimeoutMultiplier = 0;
    timeouts.ReadTotalTimeoutConstant = 60000;
    timeouts.WriteTotalTimeoutMultiplier = 0;
    timeouts.WriteTotalTimeoutConstant = 5000;
    SetCommTimeouts(handle, &timeouts);
    printf("M6-FLOW-OPEN PASS %s\n", path);
    g_passed++;
    return handle;
}

/* 0 = completed with *got bytes, 1 = timed out (no bytes), -1 = error. */
static int com_read(HANDLE com, void *buffer, DWORD length, DWORD timeout_ms, DWORD *got)
{
    OVERLAPPED ov;
    BOOL ok;
    DWORD waited;

    memset(&ov, 0, sizeof(ov));
    ov.hEvent = CreateEvent(NULL, TRUE, FALSE, NULL);
    ov.Offset = 0;
    ov.OffsetHigh = 0;
    *got = 0;
    ok = ReadFile(com, buffer, length, got, &ov);
    if (!ok && GetLastError() != ERROR_IO_PENDING) {
        DWORD error = GetLastError();
        CloseHandle(ov.hEvent);
        printf("M6-FLOW-READ-ERROR ReadFile error %lu\n", error);
        return -1;
    }
    waited = WaitForSingleObject(ov.hEvent, timeout_ms);
    if (waited == WAIT_TIMEOUT) {
        CancelIoEx(com, &ov);
        WaitForSingleObject(ov.hEvent, 5000);
        *got = 0;
        CloseHandle(ov.hEvent);
        return 1;
    }
    if (!GetOverlappedResult(com, &ov, got, FALSE)) {
        DWORD error = GetLastError();
        CloseHandle(ov.hEvent);
        printf("M6-FLOW-READ-ERROR GetOverlappedResult error %lu\n", error);
        return -1;
    }
    CloseHandle(ov.hEvent);
    return 0;
}

static int com_write(HANDLE com, const void *buffer, DWORD length)
{
    OVERLAPPED ov;
    BOOL ok;
    DWORD written = 0;

    memset(&ov, 0, sizeof(ov));
    ov.hEvent = CreateEvent(NULL, TRUE, FALSE, NULL);
    ov.Offset = 0;
    ov.OffsetHigh = 0;
    ok = WriteFile(com, buffer, length, &written, &ov);
    if (!ok && GetLastError() != ERROR_IO_PENDING) {
        printf("M6-FLOW-WRITE-ERROR WriteFile error %lu\n", GetLastError());
        CloseHandle(ov.hEvent);
        return 0;
    }
    if (WaitForSingleObject(ov.hEvent, 5000) != WAIT_OBJECT_0) {
        CancelIoEx(com, &ov);
        CloseHandle(ov.hEvent);
        printf("M6-FLOW-WRITE-ERROR write timed out\n");
        return 0;
    }
    ok = GetOverlappedResult(com, &ov, &written, FALSE);
    CloseHandle(ov.hEvent);
    return ok && written == length;
}

static SOCKET tcp_connect(int port)
{
    SOCKET sock;
    struct sockaddr_in address;
    int attempt;

    sock = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (sock == INVALID_SOCKET) {
        printf("M6-FLOW-CONNECT FAIL socket() error %d\n", WSAGetLastError());
        return INVALID_SOCKET;
    }
    memset(&address, 0, sizeof(address));
    address.sin_family = AF_INET;
    address.sin_port = htons((unsigned short)port);
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    /* The port is configured before we connect; a short retry covers a slow listener. */
    for (attempt = 0; attempt < 20; attempt++) {
        if (connect(sock, (struct sockaddr *)&address, sizeof(address)) == 0) {
            return sock;
        }
        Sleep(100);
    }
    printf("M6-FLOW-CONNECT FAIL connect(127.0.0.1:%d) error %d\n", port, WSAGetLastError());
    closesocket(sock);
    return INVALID_SOCKET;
}

static int tcp_send_all(SOCKET sock, const char *bytes, int length)
{
    int sent = 0;
    while (sent < length) {
        int result = send(sock, bytes + sent, length - sent, 0);
        if (result <= 0) {
            return 0;
        }
        sent += result;
    }
    return 1;
}

/* 0 = got `length` bytes, 1 = timed out, -1 = closed/error. */
static int tcp_recv_exact(SOCKET sock, char *buffer, int length, DWORD timeout_ms)
{
    int got = 0;
    ULONGLONG deadline = GetTickCount64() + timeout_ms;

    while (got < length) {
        ULONGLONG now = GetTickCount64();
        fd_set set;
        struct timeval tv;
        int ready;
        int result;

        if (now >= deadline) {
            return 1;
        }
        FD_ZERO(&set);
        FD_SET(sock, &set);
        tv.tv_sec = (long)((deadline - now) / 1000);
        tv.tv_usec = (long)(((deadline - now) % 1000) * 1000);
        ready = select(0, &set, NULL, NULL, &tv);
        if (ready <= 0) {
            continue;
        }
        result = recv(sock, buffer + got, length - got, 0);
        if (result <= 0) {
            return -1;
        }
        got += result;
    }
    return 0;
}

static int run_flow(int com_number, int tcp_port)
{
    HANDLE com;
    SOCKET first;
    SOCKET second;
    char buffer[64];
    DWORD got = 0;
    int result;

    com = open_com(com_number);
    if (com == INVALID_HANDLE_VALUE) {
        return g_failed;
    }
    first = tcp_connect(tcp_port);
    if (first == INVALID_SOCKET) {
        CloseHandle(com);
        return ++g_failed;
    }
    printf("M6-FLOW-CONNECT PASS peer 1 connected to 127.0.0.1:%d\n", tcp_port);
    g_passed++;

    /* Peer -> port: the accept loop accepted, the reader thread read, the parked read completed. */
    memset(buffer, 0, sizeof(buffer));
    if (!tcp_send_all(first, "AAAA1111", 8)) {
        printf("M6-FLOW-CONNECT FAIL send on peer 1\n");
        g_failed++;
    }
    result = com_read(com, buffer, 8, 5000, &got);
    check("DOWN", result == 0 && got == 8 && memcmp(buffer, "AAAA1111", 8) == 0,
          "read status=%d bytes=%lu data=%.8s", result, (unsigned long)got, buffer);

    /* Port -> peer: the application's write goes out on the accepted socket. */
    if (!com_write(com, "BBBB2222", 8)) {
        check("UP", 0, "WriteFile failed");
    } else {
        memset(buffer, 0, sizeof(buffer));
        result = tcp_recv_exact(first, buffer, 8, 3000);
        check("UP", result == 0 && memcmp(buffer, "BBBB2222", 8) == 0,
              "peer recv status=%d data=%.8s", result, buffer);
    }

    /* Second peer while the first is active: queued, not served (one client at a time). */
    second = tcp_connect(tcp_port);
    if (second == INVALID_SOCKET) {
        check("ONE-CLIENT", 0, "second connect failed");
    } else {
        tcp_send_all(second, "CCCC3333", 8);
        memset(buffer, 0, sizeof(buffer));
        result = com_read(com, buffer, 8, 1000, &got);
        check("ONE-CLIENT", result == 1 || (result == 0 && got == 0),
              "read while peer 1 is active: status=%d bytes=%lu data=%.8s", result,
              (unsigned long)got, buffer);
    }

    /* Peer 1 leaves: the port must reap it, accept peer 2 and deliver what peer 2 already sent. */
    closesocket(first);
    memset(buffer, 0, sizeof(buffer));
    result = com_read(com, buffer, 8, 8000, &got);
    check("HANDOVER", result == 0 && got == 8 && memcmp(buffer, "CCCC3333", 8) == 0,
          "read after peer 1 closed: status=%d bytes=%lu data=%.8s", result, (unsigned long)got,
          buffer);

    if (second != INVALID_SOCKET) {
        if (!com_write(com, "DDDD4444", 8)) {
            check("HANDOVER-UP", 0, "WriteFile failed");
        } else {
            memset(buffer, 0, sizeof(buffer));
            result = tcp_recv_exact(second, buffer, 8, 3000);
            check("HANDOVER-UP", result == 0 && memcmp(buffer, "DDDD4444", 8) == 0,
                  "peer 2 recv status=%d data=%.8s", result, buffer);
        }
        closesocket(second);
    }

    CloseHandle(com);
    return g_failed;
}

/* A pending read in its own thread, so the main thread can report and then wait it out. */
static DWORD WINAPI pending_read_thread(LPVOID parameter)
{
    HANDLE com = (HANDLE)parameter;
    char buffer[16];
    DWORD got = 0;
    int result = com_read(com, buffer, sizeof(buffer), 30000, &got);
    printf("M6-HOLD-READ-DONE status=%d bytes=%lu\n", result, (unsigned long)got);
    fflush(stdout);
    return 0;
}

static int run_hold(int com_number, int tcp_port, int hold_ms)
{
    HANDLE com;
    HANDLE thread;
    SOCKET peer = INVALID_SOCKET;

    com = open_com(com_number);
    if (com == INVALID_HANDLE_VALUE) {
        return g_failed;
    }
    thread = CreateThread(NULL, 0, pending_read_thread, com, 0, NULL);
    if (thread == NULL) {
        printf("M6-HOLD-PARKED FAIL CreateThread error %lu\n", GetLastError());
        CloseHandle(com);
        return ++g_failed;
    }

    if (tcp_port > 0) {
        peer = tcp_connect(tcp_port);
        if (peer != INVALID_SOCKET) {
            /* One byte in each direction, so the connection is genuinely being served. */
            tcp_send_all(peer, "H", 1);
            Sleep(300);
        }
    }

    printf("M6-HOLD-PARKED com=%d peer=%d holdMs=%d\n", com_number,
           peer == INVALID_SOCKET ? 0 : tcp_port, hold_ms);
    fflush(stdout);

    Sleep((DWORD)hold_ms);

    printf("M6-HOLD-EXIT com=%d\n", com_number);
    fflush(stdout);
    if (peer != INVALID_SOCKET) {
        closesocket(peer);
    }
    /* Do not wait for the read thread: the uninstall completed it, and a leaked thread here is
       not the driver's leak. */
    (void)thread;
    return g_failed;
}

int main(int argc, char **argv)
{
    WSADATA data;
    int result;

    setvbuf(stdout, NULL, _IONBF, 0);

    if (argc < 3) {
        printf("usage: service-peer.exe flow <com> <tcpPort>\n");
        printf("       service-peer.exe hold <com> <tcpPort|0> <holdMs>\n");
        return 2;
    }
    if (WSAStartup(MAKEWORD(2, 2), &data) != 0) {
        printf("M6-FLOW-WSA FAIL WSAStartup error %d\n", WSAGetLastError());
        return 3;
    }

    if (_stricmp(argv[1], "flow") == 0 && argc >= 4) {
        result = run_flow(atoi(argv[2]), atoi(argv[3]));
    } else if (_stricmp(argv[1], "hold") == 0 && argc >= 5) {
        result = run_hold(atoi(argv[2]), atoi(argv[3]), atoi(argv[4]));
    } else {
        printf("M6-FLOW-ARGS FAIL unknown mode %s\n", argv[1]);
        result = 2;
    }

    if (_stricmp(argv[1], "flow") == 0) {
        printf("M6-FLOW VERDICT=%s passed=%d failed=%d\n", result == 0 ? "PASS" : "FAIL", g_passed,
               g_failed);
    }
    WSACleanup();
    return result;
}
