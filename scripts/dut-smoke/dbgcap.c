/*
 * dbgcap.exe -- capture OutputDebugStringA from every process for N seconds.
 *
 * The M6 DoD asks for WSACleanup to be "proven by a debug-trace line saying so". The Rust driver
 * prints that line with wdk::println!, which in a UMDF host is OutputDebugStringA (PLAN R13), and
 * OutputDebugString is only delivered to a process that owns the DBWIN_BUFFER shared section --
 * i.e. a debug-output listener like this one. DebugView would do the same job, but it is not part
 * of the DUT image and a hand-copied third-party binary is exactly the kind of parallel artefact
 * this project keeps out of its evidence.
 *
 * usage: dbgcap.exe <seconds> <outFile>
 *        appends "pid: message" lines; exits when the time is up.
 *
 * Build: scripts/dut-smoke/build-m6-tools.sh  ->  bin/tools/dbgcap.exe
 */

#include <windows.h>
#include <stdio.h>
#include <stdlib.h>

#define DBWIN_BUFFER_SIZE 4096

int main(int argc, char **argv)
{
    HANDLE buffer_ready;
    HANDLE data_ready;
    HANDLE mapping;
    void *view;
    FILE *out;
    int seconds;
    ULONGLONG deadline;

    if (argc < 3) {
        printf("usage: dbgcap.exe <seconds> <outFile>\n");
        return 2;
    }
    seconds = atoi(argv[1]);
    if (seconds <= 0) {
        seconds = 60;
    }

    out = fopen(argv[2], "a");
    if (out == NULL) {
        printf("DBGCAP-ERROR cannot open %s\n", argv[2]);
        return 3;
    }

    buffer_ready = CreateEventA(NULL, FALSE, FALSE, "DBWIN_BUFFER_READY");
    data_ready = CreateEventA(NULL, FALSE, FALSE, "DBWIN_DATA_READY");
    mapping = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, DBWIN_BUFFER_SIZE,
                                 "DBWIN_BUFFER");
    if (buffer_ready == NULL || data_ready == NULL || mapping == NULL) {
        fprintf(out, "DBGCAP-ERROR events=%lu/%lu mapping=%lu\n", GetLastError(),
                (unsigned long)(data_ready == NULL), (unsigned long)(mapping == NULL));
        fclose(out);
        return 4;
    }
    view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, DBWIN_BUFFER_SIZE);
    if (view == NULL) {
        fprintf(out, "DBGCAP-ERROR MapViewOfFile %lu\n", GetLastError());
        fclose(out);
        return 5;
    }

    fprintf(out, "DBGCAP-START pid=%lu seconds=%d\n", GetCurrentProcessId(), seconds);
    fflush(out);
    SetEvent(buffer_ready);

    deadline = GetTickCount64() + (ULONGLONG)seconds * 1000;
    while (GetTickCount64() < deadline) {
        if (WaitForSingleObject(data_ready, 500) == WAIT_OBJECT_0) {
            DWORD pid = *(DWORD *)view;
            const char *text = (const char *)view + sizeof(DWORD);
            fprintf(out, "%lu: %s\n", (unsigned long)pid, text);
            fflush(out);
            SetEvent(buffer_ready);
        }
    }

    fprintf(out, "DBGCAP-END\n");
    fflush(out);
    fclose(out);
    UnmapViewOfFile(view);
    CloseHandle(mapping);
    CloseHandle(data_ready);
    CloseHandle(buffer_ready);
    return 0;
}
