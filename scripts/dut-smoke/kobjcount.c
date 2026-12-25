/*
 * kobjcount.exe -- how many objects live in \KernelObjects right now.
 *
 * The M6 DoD asks that ten install/uninstall cycles leave "handle count and \KernelObjects
 * stable". The named kernel objects WDF and Winsock create (the WUDF host's named events, the
 * driver's objects) appear in the object-manager directory \KernelObjects, and the directory is
 * the one place a leak of a permanent named object shows up without a debugger. There is no Win32
 * API for it, so this walks it with NtQueryDirectoryObject -- the same call WinObj uses.
 *
 * usage: kobjcount.exe
 *        prints "KERNELOBJECTS count=<n>" and exits 0, or "KERNELOBJECTS ERROR ..." and exits 1.
 *
 * Build: scripts/dut-smoke/build-m6-tools.sh  ->  bin/tools/kobjcount.exe
 */

#include <windows.h>
#include <winternl.h>
#include <stdio.h>

typedef struct _OBJDIR_INFORMATION {
    UNICODE_STRING ObjectName;
    UNICODE_STRING ObjectTypeName;
    BYTE Data[1];
} OBJDIR_INFORMATION;

typedef NTSTATUS(NTAPI *NtOpenDirectoryObjectFn)(PHANDLE, ACCESS_MASK, PVOID);
typedef NTSTATUS(NTAPI *NtQueryDirectoryObjectFn)(HANDLE, PVOID, ULONG, BOOLEAN, BOOLEAN, PULONG,
                                                  PULONG);

#define OBJDIR_BUFFER (64 * 1024)

int main(void)
{
    HMODULE ntdll = GetModuleHandleA("ntdll.dll");
    NtOpenDirectoryObjectFn NtOpenDirectoryObject;
    NtQueryDirectoryObjectFn NtQueryDirectoryObject;
    OBJECT_ATTRIBUTES attributes;
    UNICODE_STRING name;
    HANDLE directory = NULL;
    NTSTATUS status;
    unsigned char *buffer = NULL;
    unsigned long count = 0;
    unsigned long context = 0;
    int restart = 1;

    if (ntdll == NULL) {
        printf("KERNELOBJECTS ERROR no ntdll\n");
        return 1;
    }
    NtOpenDirectoryObject = (NtOpenDirectoryObjectFn)GetProcAddress(ntdll, "NtOpenDirectoryObject");
    NtQueryDirectoryObject =
        (NtQueryDirectoryObjectFn)GetProcAddress(ntdll, "NtQueryDirectoryObject");
    if (NtOpenDirectoryObject == NULL || NtQueryDirectoryObject == NULL) {
        printf("KERNELOBJECTS ERROR no NtQueryDirectoryObject\n");
        return 1;
    }

    /* "\\KernelObjects" -- built by hand so the compiler does not fight the escapes. */
    {
        static WCHAR path[] = {'\\', 'K', 'e', 'r', 'n', 'e', 'l', 'O', 'b', 'j', 'e', 'c', 't',
                               's', 0};
        name.Buffer = path;
        name.Length = (USHORT)((sizeof(path) / sizeof(WCHAR)) - 1) * sizeof(WCHAR);
        name.MaximumLength = (USHORT)(sizeof(path));
    }
    attributes.Length = sizeof(attributes);
    attributes.RootDirectory = NULL;
    attributes.ObjectName = &name;
    attributes.Attributes = OBJ_CASE_INSENSITIVE;
    attributes.SecurityDescriptor = NULL;
    attributes.SecurityQualityOfService = NULL;

    status = NtOpenDirectoryObject(&directory, 0x0001 /* DIRECTORY_QUERY */, &attributes);
    if (status < 0) {
        printf("KERNELOBJECTS ERROR NtOpenDirectoryObject 0x%08lx\n", (unsigned long)status);
        return 1;
    }

    buffer = (unsigned char *)HeapAlloc(GetProcessHeap(), 0, OBJDIR_BUFFER);
    if (buffer == NULL) {
        printf("KERNELOBJECTS ERROR out of memory\n");
        CloseHandle(directory);
        return 1;
    }

    for (;;) {
        status = NtQueryDirectoryObject(directory, buffer, OBJDIR_BUFFER, TRUE, restart, &context,
                                        NULL);
        restart = 0;
        if (status == 0x8000001A /* STATUS_NO_MORE_ENTRIES */) {
            break;
        }
        if (status < 0) {
            printf("KERNELOBJECTS ERROR NtQueryDirectoryObject 0x%08lx\n", (unsigned long)status);
            HeapFree(GetProcessHeap(), 0, buffer);
            CloseHandle(directory);
            return 1;
        }
        count++;
    }

    HeapFree(GetProcessHeap(), 0, buffer);
    CloseHandle(directory);
    printf("KERNELOBJECTS count=%lu\n", count);
    return 0;
}
