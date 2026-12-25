# 01 — Inventory of the existing VirtualSerial UMDF driver

Status: factual inventory, produced before any conversion work.
Source: the source tree at commit `1ae1077` ("Merge pull request #27 from HollisTech/feature-moveDevManager"), branch `main`, working tree clean when the inventory started. Later commits on `main` only add files under `docs/rust-conversion/`; no source file referenced here has changed since `1ae1077`.
Method: every tracked source file was read; API surface was extracted mechanically from the five driver sources plus the shared headers; build configuration was read from the `.vcxproj` files, the BuildTools property sheets, the recorded build artifacts (`ComPort/x64/*/htsVsp.tlog/*.command.1.tlog`, plus the ARM64 equivalent) and the checked-in build logs under `logs/`. Struct layouts were verified with `ctypes` (MSVC-compatible ABI).

Anything that could not be established from the repository is marked **unknown, needs investigation** rather than guessed.

---

## 1. What the product is

`HtsVsp` is a **user-mode (UMDF 2) driver** that presents a Windows COM port and connects its lower edge to a TCP socket. Intended use: point WinDbg at a Windows VM's serial console on XenServer/XCP-ng, where the host exposes the guest serial port as a TCP pty.

Two deliverables plus two test harnesses:

| Artifact | Project | Purpose |
|---|---|---|
| `HtsVsp.dll` (+ `htsvsp.inf`, `htsvsp.cat`) | `ComPort/htsvsp.vcxproj` | The driver itself |
| `vspControl.exe` | `App/vspControl/vspControl.vcxproj` | Installs/uninstalls the driver, creates/removes/enables/disables devices, finds the HTS port, configures the network side, sets trace level, prints stats, deletes COM ports from the COM database |
| `FileTransfer.exe` | `App/FileTransfer/FileTransfer.vcxproj` | Test helper: TCP server that watches a directory and streams files to a connected client |
| `unitTest.exe` | `App/unitTest/unitTest.vcxproj` | gtest/gmock unit tests for the `DeviceManager`/`ISystemApi` layer of the control app |

---

## 2. Repository layout map

51 tracked files make up the code, build and metadata tree (the `docs/rust-conversion/` files added by this and the sibling tasks are not part of that count). `BuildTools` is a git submodule (`https://github.com/HollisTech/BuildTools.git`, pinned at `4505add1b96a26322b87a1000d83fffd57d1fbad`). Grouped by role; the "Role" column is the accounting entry for each file.

### 2.1 Driver (`ComPort/`)

| File | Role |
|---|---|
| `ComPort/driver.cpp` | `DriverEntry`, `EvtDeviceAdd`, `EvtDriverContextCleanup`; `Globals` definition; Winsock start/stop |
| `ComPort/driver.h` | Declarations of the three driver-level callbacks above |
| `ComPort/device.cpp` | `DeviceCreate`, `DeviceConfigure` (interface, symbolic link, registry, events, timers), `DeviceGetPdoName`, `DeviceWriteLegacyHardwareKey`, `EvtDeviceCleanup`, serial register accessors (`Get/SetBaudRate`, `Get*ControlRegisterPtr`, `SetValidDataMask`, `Set/GetTimeouts`) |
| `ComPort/device.h` | `DEVICE_CONTEXT`, `WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(DEVICE_CONTEXT, GetDeviceContext)`, symbol-link/registry name macros, accessor prototypes |
| `ComPort/queue.cpp` | `QueueCreate` (3 queues), `EvtIoRead`, `EvtIoWrite`, `EvtIoDeviceControl` (the whole IOCTL switch), `SerialGetIoctlName`, `RequestCopyFromBuffer/ToBuffer`, `QueueProcessWriteBytes` (AT-command parser — not called), `QueueProcessGet/SetLineControl`, `EvtReadQueueReady`, `EvtIntervalTimer`, `EvtTotalTimer`, `EvtReadRequestCancel` |
| `ComPort/queue.h` | `QUEUE_CONTEXT`, `REQUEST_CONTEXT`, both context-type macros, `DATA_BUFFER_SIZE` 1024, `COMMAND_MATCH_STATE_*`, callback prototypes |
| `ComPort/network.cpp` | Entire Winsock layer: `WinSockInitialize/Cleanup/Create`, `CleanupNetwork`, `CloseNetwork`, `WinSockSend`, `calculateReadTimers`, `processRequest`, `ClientThread`, `ServiceThread`, `stopThread`, `cleanupSocket`, `ConfigureClient`, `ConfigureService` |
| `ComPort/network.h` | Winsock prototypes, `#pragma comment(lib, "Ws2_32.lib")`, no data types of its own |
| `ComPort/ringbuffer.cpp` | `RingBufferInitialize`, `RingBufferWrite/Read`, `RingBufferGetAvailableSpace/Data` (only `Initialize` is reached at runtime — see §10.6) |
| `ComPort/ringbuffer.h` | `RING_BUFFER` (`Size`, `Base`, `End`, `Head`, `Tail`) + prototypes; long comment describing a single-producer/single-consumer design that the current code does not use |
| `ComPort/serial.h` | Serial register bit constants, user-mode re-declarations of the `IOCTL_SERIAL_*` codes and the `SERIAL_BAUD_RATE`/`SERIAL_LINE_CONTROL`/`SERIAL_TIMEOUTS` structs, and `#include <ntddmodm.h>` at the end |
| `ComPort/internal.h` | The one header everything includes: `windows.h`/`wdf.h`, Winsock, the project headers, `CTX_GLOBAL_DATA Globals`, the `Trace()` macro and `ASSERT` |
| `ComPort/htsvsp.inx` | The INF template (stamped by `stampinf` into `htsvsp.inf`) |
| `ComPort/htsvsp.rc` | Version resource: `VFT_DLL`, `VFT2_DRV_COMM`, "HTS Virtual SerialPort", `HtsVsp.dll` |
| `ComPort/htsvsp.vcxproj` | The driver project |
| `ComPort/htsvsp.vcxproj.Filters` | IDE file grouping only |

### 2.2 Control application (`App/`)

| File | Role |
|---|---|
| `App/vspControl/vspControl.cpp` | `main` (cxxopts CLI), `findHtsVsp`, `testHtsVspPort`, `configVSp`, `setTraceLevel`, `reportStatistics`, `setWaitUnits`, `listComportDatabase`, `deleteComPort`, `echoService` |
| `App/vspControl/PortDeviceManager.cpp` | `PortDeviceManager`: `getPortName` (reads `PortName` from the device hardware key), remove/list/enable/disable callbacks |
| `App/vspControl/PortDeviceManager.h` | `PortDeviceManager : SoftwareDeviceManager` |
| `App/vspControl/vspControl.vcxproj` | Control app project (links `OneCore.lib`, `Msports.lib`, `SetupApi.lib`) |
| `App/vspControl/vspControl.vcxproj.filters` | IDE grouping only |
| `App/vspControl/vspControl.rc` | Version resource for `vspControl.exe` |
| `App/DeviceManager/DeviceManager.cpp` | `DeviceManager` + `SoftwareDeviceManager`: install/uninstall/list/add/remove/enable/disable via SetupAPI, registry enumeration, hardware-ID matching, `DIF_REMOVE`/`DIF_PROPERTYCHANGE`/`DIF_REGISTERDEVICE` |
| `App/DeviceManager/DeviceManager.h` | `enumContext`/`enumListContext`/`enumDeviceContext`, `CallbackFunc` = `std::function<int(enumContext*)>`, class declarations |
| `App/DeviceManager/devapi.cpp` | `SystemApi::removeDriver`/`updateDriver`/`installDevice` — `LoadLibrary("newdev.dll")` + `GetProcAddress` for `DiUninstallDriverA`, `UpdateDriverForPlugAndPlayDevicesA`, `DiInstallDevice` |
| `App/DeviceManager/devapi.h` | `ISystemApi` pure-virtual seam (21 methods), `SystemApi` real implementation, RAII wrappers `HDevInfoHandle`, `RegKeyHandle`, `ModuleHandle` |
| `App/FileTransfer/FileTransfer.cpp` | TCP file feeder: `createListeningSocket`, `transferLoop` (`ReadDirectoryChangesW` + `GetOverlappedResultEx`), `logSocketData`, `is_data_available_ioctl` (WSAPoll), `timestamp()` via `std::format` |
| `App/FileTransfer/FileTransfer.vcxproj` | File-transfer project |
| `App/FileTransfer/FileTransfer.vcxproj.filters` | IDE grouping only |
| `App/unitTest/deviceManagerTest.cpp` | gtest fixture `DeviceManagerUnitTest`, `TestDeviceManager` subclass, `makeMultiString`, 17 `TEST_F`/`TEST` cases |
| `App/unitTest/MockSystemApi.h` | gmock `MockSystemApi : ISystemApi` |
| `App/unitTest/unitTest.vcxproj` | Test project (Win32/x64 only, `/MD`) |
| `App/unitTest/Directory.Build.targets` | Imports `packages\gmock.1.11.0\build\native\gmock.targets` |

### 2.3 Shared headers (`inc/`)

| File | Role |
|---|---|
| `inc/htsvsp.h` | **The ABI between driver and app**: the 7 `IOCTL_HTSVSP_*` codes, `HTS_VSP_CONFIG`, `HTS_VSP_REPORT` |
| `inc/Logger.h` | Header-only `Logger` with static `std::mutex`, `std::ostringstream`, `lock_guard`; used only by `unitTest` (which defines the statics) |
| `inc/cxxopts.hpp` | Bundled cxxopts 3.2.0 single header (2 878 lines) — CLI parsing for both apps |
| `inc/version.h` | Company/product strings for the version resource |
| `inc/version.props` | `verMajor`/`verMinor`/`verRev` = 1.0.0, imported by `htsCommon.props` |

### 2.4 Build, CI and metadata (root)

| File | Role |
|---|---|
| `htsvsp.sln` | Solution: `htsVsp`, `vspControl`, `unitTest`, `FileTransfer`; platforms `Debug|ARM64`, `Debug|x64`, `Release|ARM64`, `Release|x64` |
| `directory.build.props` | Auto-imports the NuGet WDK/SDK props from `packages/` |
| `packages.config` | NuGet: `Microsoft.Windows.SDK.CPP{,.x64,.arm64}` and `Microsoft.Windows.WDK.{x64,arm64}` 10.0.28000.2526, `gmock` 1.11.0 |
| `codeql.build.json` | Build options for the CodeQL run: toolset `VS2026`, Release/x64, `projectPath ./ComPort`, `codeqlSuite mustrun`, `dvl true` |
| `allowed-warnings.json` | Allowed-warnings regex list for the build (`build-tracer.log … being used by another process`) |
| `.protected-branches.json` | Protected-branch regexes (`release-.*`) |
| `.gitmodules` | Declares the `BuildTools` submodule |
| `.gitignore` | Ignores `bin/`, `logs/`, `packages/`, `x64/`, `ARM64/`, `*.user`, `*.sarif`, `inc/ntverp.h`, `inc/buildnumber.props`, `sympath.json`, `signing.json`, `ComPort/installDriver.ps1`, `ComPort/removeDriver.ps1` |
| `BuildTools` (gitlink) | Submodule: `build.ps1`, `buildFuncs.psm1`, `codeql.ps1`, `createCab.ps1`, `driverProject.ps1`, `signobject.ps1`, `updateProject.ps1`, `updatesyms.ps1`, `versionfiles.ps1`, `wdkEnv.ps1`, `htsCommon.props`, `htsCommon.targets`, `codeql.json`, `docs/`, `tests/` |
| `README.md` | Build instructions (VS2022 + WDK 10.0.26100.1), CodeQL usage, components, install instructions, XenServer/XCP-ng setup notes |
| `LICENSE` | MIT-style, Hollis Technology Solutions |

### 2.5 Present in the working tree but not tracked

These are gitignored yet part of the real build/deploy story, so they are recorded here:

| Path | What it is |
|---|---|
| `ComPort/installDriver.ps1` | devcon-based install; also a `pnputil`-based uninstall path. Contains a syntax error and undefined variables (`string]::IsNullOrEmpty`, `$infName`) — it is not usable as-is |
| `ComPort/removeDriver.ps1` | `pnputil /delete-driver` for class `Ports` + `Original Name htsvsp.inf`, then `pnputil /remove-device /deviceid "UMDF\HtsVsp"` |
| `signing.json` | `certThumbPrint 7b2da42f69389952e78b47b1c8ddb4837a148d68`, two RFC3161 time servers — consumed by `BuildTools/signobject.ps1` |
| `sympath.json` | `symServer \\nasrack\Homeshare\symbols`, product name — consumed by `BuildTools/updatesyms.ps1` |
| `inc/ntverp.h` | Generated from the Windows Kits (`#include`d by both `.rc` files) |
| `inc/buildnumber.props` | Generated per build; currently `BuildNumber 84` → version `1.0.0.84` |
| `bin/`, `logs/`, `packages/`, `x64/`, `ComPort/x64|ARM64/`, `App/*/x64|ARM64/` | Build outputs; `logs/` holds real build logs (`Build_Release_x64.log`, `Rebuild_Release_x64_warnings.log`, `codeql/HtsVsp_Release_x64.sarif`, `…DVL.XML`) |

---

## 3. Driver model and entry points

### 3.1 Model

* **UMDF version 2.33**, minimum required 2.31 (`UMDF_VERSION_MAJOR 2`, `UMDF_VERSION_MINOR 33`, `UMDF_MINIMUM_VERSION_REQUIRED 31` in `htsvsp.vcxproj`; confirmed on the compile command line as `/D UMDF_VERSION_MAJOR=2 /D UMDF_VERSION_MINOR=33 /D UMDF_MINIMUM_VERSION_REQUIRED=31 /D UMDF_USING_NTSTATUS`).
* `DriverType UMDF`, `ConfigurationType DynamicLibrary`, `PlatformToolset WindowsUserModeDriver10.0`, `DriverTargetPlatform Desktop`, `TargetVersion Windows10`.
* Installed as a **software (root-enumerated) device**: hardware ID `UMDF\HtsVsp`, `Include=WUDFRD.inf`, `Needs=WUDFRD.NT` — the UMDF reflector is the kernel-side function driver; `HtsVsp.dll` runs in `WUDFHost.exe`.
* No KMDF code path is compiled: `_KERNEL_MODE` is never defined (the `#ifdef _KERNEL_MODE` branches in `internal.h`, `serial.h`, `queue.cpp` are dead in this build).

### 3.2 Callback table (complete)

| Callback | WDF type | Registered in | What it does |
|---|---|---|---|
| `DriverEntry` | `DRIVER_INITIALIZE` | UMDF loader | Sets `Globals.TraceLevel` (INFO if `DBG`, else ERROR) and `Globals.WaitUnits = 3`, calls `WinSockInitialize()` (`WSAStartup`), then `WdfDriverCreate` with `EvtDeviceAdd` |
| `EvtDeviceAdd` | `EVT_WDF_DRIVER_DEVICE_ADD` | `WdfDriverCreate` | `DeviceCreate()` then `DeviceConfigure()`; no PnP/power callbacks registered |
| `EvtDriverContextCleanup` | `EVT_WDF_OBJECT_CONTEXT_CLEANUP` | assigned to a `WDF_OBJECT_ATTRIBUTES` that is **never passed** to `WdfDriverCreate` (see §10.1) | would call `WinSockCleanup()` |
| `EvtDeviceCleanup` | `EVT_WDF_DEVICE_CONTEXT_CLEANUP` | device attributes (`EvtCleanupCallback`) | `CloseNetwork()`, delete the `HARDWARE\DEVICEMAP\SERIALCOMM` value and key, `CloseHandle` on 4 events, stop both timers |
| `EvtIoRead` | `EVT_WDF_IO_QUEUE_IO_READ` | default queue | Validates the output buffer, snapshots `WDF_REQUEST_PARAMETERS` into the request context, forwards the request to the manual read queue |
| `EvtIoWrite` | `EVT_WDF_IO_QUEUE_IO_WRITE` | default queue | `WdfRequestRetrieveInputMemory` → `WinSockSend`, completes with `Length` as information |
| `EvtIoDeviceControl` | `EVT_WDF_IO_QUEUE_IO_DEVICE_CONTROL` | default queue | The whole IOCTL switch (§6) |
| `EvtReadQueueReady` | `EVT_WDF_IO_QUEUE_STATE` | `WdfIoQueueReadyNotify` on the read queue | Sets `ReadQueueEvent` |
| `EvtIntervalTimer` | `EVT_WDF_TIMER` | interval timer | Sets `IntervalTimerEvent` |
| `EvtTotalTimer` | `EVT_WDF_TIMER` | total timer | Sets `TotalTimerEvent` |
| `EvtReadRequestCancel` | `EVT_WDF_REQUEST_CANCEL` | `WdfRequestMarkCancelableEx` (from the client thread) | Sets `CancelEvent` |

**Not implemented at all:** `EvtDeviceFileCreate`/`EvtFileCleanup`/`EvtFileClose` (no per-handle state; the INF sets `UmdfFileObjectPolicy = AllowNullAndUnknownFileObjects`), any PnP or power callback (`EvtDevicePrepareHardware`, `EvtDeviceD0Entry/Exit`, `EvtDeviceReleaseHardware`, `EvtDeviceSurpriseRemoval`, `EvtDeviceSelfManagedIo*`), interrupts, DMA, `WdfIoTarget*` (no I/O targets), `WdfSpinLock`/`WdfWaitLock`, `WdfObjectDelete`, control devices.

### 3.3 Queues

| Queue | Dispatch | Context | Callbacks |
|---|---|---|---|
| default | `WdfIoQueueDispatchParallel` | `QUEUE_CONTEXT` | `EvtIoRead`, `EvtIoWrite`, `EvtIoDeviceControl` |
| read queue | `WdfIoQueueDispatchManual` | none | none (drained by `ClientThread`) + `EvtReadQueueReady` notify |
| wait-mask queue | `WdfIoQueueDispatchManual` | none | none (used only as parking space for `IOCTL_SERIAL_WAIT_ON_MASK`) |

Requests inherit `REQUEST_CONTEXT` because `WdfDeviceInitSetRequestAttributes` was given attributes built with `WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, REQUEST_CONTEXT)`.

### 3.4 Threads, events and timers — the shape of the data path

The driver is **not** callback-driven end to end. It creates its own Win32 threads and uses WDF objects as wake-up sources, hand-rolling an event loop:

```
EvtIoRead ──► read queue (manual)  ──┐
                                     ├── ClientThread: WdfIoQueueRetrieveNextRequest()
WDFTIMER (interval, total) ─► event ─┤   recv() into request buffer
WDF io queue ready-notify  ─► event ─┤   WdfRequestCompleteWithInformation()
request cancel callback    ─► event ─┤
socket FD_READ (WSAEventSelect) ─────┘   WSAWaitForMultipleEvents(6 events, 500 ms or INFINITE)
```

* `ClientThread` and `ServiceThread` are created with `CreateThread` (raw Win32 threads, not `WdfWorkItem` and not framework-owned callback threads).
* `ServiceThread` (server mode) waits on `{ServiceSocketEvent, ThreadEvent, ClientThreadHandle}`; on `FD_ACCEPT` it `accept()`s, sets `WSAEventSelect(FD_READ)` on the client socket, and spawns `ClientThread`. One client at a time.
* `ClientThread` waits on six handles: client socket event, thread-terminate event, read-queue event, cancel event, interval-timer event, total-timer event.
* The two `WDFTIMER`s are created with `AutomaticSerialization = TRUE`, parented to the device, and used only to `SetEvent` — the actual timeout policy lives in `calculateReadTimers()` (a port of the classic serial-sample read-timeout logic) and in `ClientThread`'s `WaitUnits`-based `STATUS_TIMEOUT`.
* Default `Globals.WaitUnits = 3` → a read with no serial timeouts set completes with `STATUS_TIMEOUT` after roughly 3 × 500 ms.
* Synchronization: `attributes.SynchronizationScope = WdfSynchronizationScopeDevice` serialises WDF callbacks at device scope. Access to shared fields from the two driver threads is unsynchronised apart from `InterlockedCompareExchange` on the line-control register; the design relies on "only one reader thread at a time" comments in `ringbuffer.h`.

### 3.5 Device exposure

1. `WdfDeviceCreateDeviceInterface(device, &GUID_DEVINTERFACE_COMPORT, NULL)` — no reference string.
2. Reads `PortName` (e.g. `COM7`) from the device hardware key (`PLUGPLAY_REGKEY_DEVICE`, `KEY_QUERY_VALUE`) — written by `MsPorts!PortsClassInstaller` because the INF declares `Class=Ports`.
3. Creates symbolic link `\DosDevices\Global\<PortName>`.
4. Queries `DevicePropertyPhysicalDeviceObjectName` and writes `HARDWARE\DEVICEMAP\SERIALCOMM`: value name = PDO name, value = `COMx`. Removed again in `EvtDeviceCleanup`.

---

## 4. WDF API surface, by category

Extracted mechanically from `ComPort/*.cpp`/`*.h`. Every symbol below appears in the driver sources.

**Driver / init**
`WdfDriverCreate`, `WDF_DRIVER_CONFIG_INIT`, `WdfDriverWdmGetDriverObject` (only inside the commented-out `WPP_CLEANUP`).

**Device**
`WdfDeviceCreate`, `WdfDeviceInitSetRequestAttributes`, `WdfDeviceCreateDeviceInterface`, `WdfDeviceCreateSymbolicLink`, `WdfDeviceOpenRegistryKey`, `WdfDeviceOpenDevicemapKey`, `WdfDeviceAllocAndQueryProperty` (`DevicePropertyPhysicalDeviceObjectName`, `NonPagedPoolNx`).

**Object attributes / context**
`WDF_OBJECT_ATTRIBUTES`, `WDF_OBJECT_ATTRIBUTES_INIT`, `WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE`,
`WDF_DECLARE_CONTEXT_TYPE_WITH_NAME` (DEVICE_CONTEXT, QUEUE_CONTEXT, REQUEST_CONTEXT),
`WdfSynchronizationScopeDevice`, `WDF_NO_OBJECT_ATTRIBUTES`, `WDF_NO_HANDLE`, `WDFOBJECT`, `WDFCONTEXT`.

**Queue**
`WdfIoQueueCreate`, `WDF_IO_QUEUE_CONFIG`, `WDF_IO_QUEUE_CONFIG_INIT`, `WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE`, `WdfIoQueueDispatchParallel`, `WdfIoQueueDispatchManual`, `WdfIoQueueReadyNotify`, `WdfIoQueueRetrieveNextRequest`, `WdfRequestForwardToIoQueue`.

**Request / memory**
`WdfRequestRetrieveInputMemory`, `WdfRequestRetrieveOutputMemory`, `WdfRequestRetrieveOutputBuffer`, `WdfRequestGetParameters`, `WDF_REQUEST_PARAMETERS`, `WDF_REQUEST_PARAMETERS_INIT`, `WdfRequestForwardToIoQueue`, `WdfRequestMarkCancelableEx`, `WdfRequestUnmarkCancelable`, `WdfRequestComplete`, `WdfRequestCompleteWithInformation`, `WdfRequestSetInformation`, `WDFMEMORY`, `WdfMemoryGetBuffer`, `WdfMemoryCopyFromBuffer`, `WdfMemoryCopyToBuffer`.

**Registry / string**
`WdfRegistryQueryUnicodeString`, `WdfRegistryAssignUnicodeString`, `WdfRegistryRemoveValue`, `WdfRegistryRemoveKey`, `WdfRegistryClose`, `WDFKEY`, `RtlInitUnicodeString`, `DECLARE_CONST_UNICODE_STRING`, `DECLARE_UNICODE_STRING_SIZE`, `UNICODE_STRING`, `wcscpy_s`, `wcscat_s`, `wcslen`.

**Timer**
`WdfTimerCreate`, `WDF_TIMER_CONFIG`, `WDF_TIMER_CONFIG_INIT`, `AutomaticSerialization`, `WdfTimerStart`, `WdfTimerStop`, `WdfTimerGetParentObject`, `WDF_REL_TIMEOUT_IN_MS`, `WDFTIMER`.

**Memory primitives**
`RtlZeroMemory`, `RtlCopyMemory`, `RtlAssert` (via `ASSERT`), `InterlockedCompareExchange`.

**Buffering / I/O type**
No `WdfDeviceInitSetIoType` / `WdfDeviceInitSetIoTypeEx` call → default buffering applies; every IOCTL is `METHOD_BUFFERED`.

**Tracing**
No WPP. `Trace(level, fmt, ...)` expands to `DbgPrintEx(DPFLTR_IHVDRIVER_ID, TRACE_LEVEL_ERROR, "htsvsp!" __FUNCTION__ " " fmt "\n", ...)` guarded by `if (level <= Globals.TraceLevel)`; levels are `DPFLTR_ERROR_LEVEL 0`, `DPFLTR_TRACE_LEVEL 2`, `DPFLTR_INFO_LEVEL 3` (from `dpfilter.h`). `WPP_CLEANUP` exists only in a comment.

**Not present anywhere in the driver:** interrupts (`WdfInterrupt*`), DMA, power callbacks, `WdfWorkItem`, `WdfSpinLock*`, `WdfWaitLock*`, `WdfObjectDelete`, `WdfChildList*`, `WdfCollection*`, `WdfString*`, `WdfRequestFormatRequestUsingCurrentType`, `WdfIoTarget*`, `WdfFileObject*`, `WdfUsbTarget*`.

---

## 5. Non-WDF/native API surface (needed by any Rust port)

**Winsock 2 (all direct, no wrapper):** `WSAStartup`, `WSACleanup`, `WSAGetLastError`, `socket`, `closesocket`, `bind`, `listen`, `accept`, `connect`, `send`, `recv`, `setsockopt` (`TCP_NODELAY`), `getaddrinfo`, `freeaddrinfo`, `htonl`/`htons`, `WSACreateEvent`, `WSACloseEvent`, `WSAEventSelect`, `WSAEnumNetworkEvents`, `WSAWaitForMultipleEvents`, `WSA_INVALID_EVENT`, `WSA_WAIT_IO_COMPLETION`, `FD_READ`, `FD_ACCEPT`, `WSAEWOULDBLOCK`.

**Kernel/Win32 thread & sync:** `CreateThread`, `TerminateThread`, `WaitForSingleObject`, `CreateEvent`, `SetEvent`, `CloseHandle`, `SwitchToThread`, `GetLastError`.

**Diagnostics:** `DbgPrintEx`, `DPFLTR_IHVDRIVER_ID`.

**Headers relied on transitively:** `GUID_DEVINTERFACE_COMPORT` and `IOCTL_SERIAL_LSRMST_INSERT` are defined in `winioctl.h`, which is what this build actually resolves them from — `serial.h` includes `<ntddmodm.h>` instead of `<ntddser.h>`, with the comment "ntddser.h is conflicted with winioctl.h which is included from wdf.h". `ntddser.h` defines the same GUID independently, so the two definitions must not be mixed.

---

## 6. IOCTLs and device interfaces

`FILE_DEVICE_SERIAL_PORT` = `0x1b`; all HTS codes are `CTL_CODE(FILE_DEVICE_SERIAL_PORT, 200+n, METHOD_BUFFERED, FILE_ANY_ACCESS)`.

### 6.1 Vendor IOCTLs (`inc/htsvsp.h`)

| IOCTL | Function / code | Input | Output | Semantics |
|---|---|---|---|---|
| `IOCTL_HTSVSP_IDENTIFY` | 200 / `0x001B0320` | — | — | `STATUS_SUCCESS`. Used by `vspControl` to test whether a COM port is ours |
| `IOCTL_HTSVSP_CONFIGURE` | 201 / `0x001B0324` | `HTS_VSP_CONFIG` (260 bytes) | — | `closeConnections` → `CloseNetwork()`; else `clientMode` → `ConfigureClient()` (DNS/`getaddrinfo`, `connect`, `TCP_NODELAY`, start `ClientThread`); else `ConfigureService()` (`bind` INADDR_ANY, `listen(2)`, `WSAEventSelect(FD_ACCEPT)`, start `ServiceThread`). Returns `STATUS_SUCCESS`/`STATUS_UNSUCCESSFUL` |
| `IOCTL_HTSVSP_SET_LOGLEVEL` | 202 / `0x001B0328` | `DWORD` | — | Sets `Globals.TraceLevel` if `<= TRACE_LEVEL_MAX (3)`; returns `STATUS_SUCCESS` even when the value is rejected |
| `IOCTL_HTSVSP_GET_LOGLEVEL` | 203 / `0x001B032C` | — | `DWORD` | Current `Globals.TraceLevel` |
| `IOCTL_HTSVSP_REPORT` | 204 / `0x001B0330` | — | `HTS_VSP_REPORT` (88 bytes) | Copies per-device counters, after stamping `traceLevel`/`waitUnits` into the struct |
| `IOCTL_HTSVSP_GET_WAIT_UNITS` | 205 / `0x001B0334` | — | `DWORD` | `Globals.WaitUnits` |
| `IOCTL_HTSVSP_SET_WAIT_UNITS` | 206 / `0x001B0338` | `DWORD` | — | `Globals.WaitUnits` |

### 6.2 Serial IOCTLs

Codes are the standard serial ones (`CTL_CODE(FILE_DEVICE_SERIAL_PORT, fn, METHOD_BUFFERED, FILE_ANY_ACCESS)`); with device `0x1b` they evaluate to `0x001B0000 | (fn << 2)`, e.g. `SET_BAUD_RATE` (fn 1) = `0x001B0004`, `GET_TIMEOUTS` (fn 8) = `0x001B0020`, `SET_MODEM_CONTROL` (fn 38) = `0x001B0098`.

"Copies N bytes in/out" means `RequestCopyTo/FromBuffer` with a fixed size, i.e. the caller's buffer must be at least that large.

| IOCTL | In | Out | Behaviour |
|---|---|---|---|
| `IOCTL_SERIAL_SET_BAUD_RATE` (1) | `SERIAL_BAUD_RATE` (4) | — | Stored in `DEVICE_CONTEXT.BaudRate`; hardware ignored |
| `IOCTL_SERIAL_GET_BAUD_RATE` (20) | — | `SERIAL_BAUD_RATE` | Stored value |
| `IOCTL_SERIAL_SET_LINE_CONTROL` (3) | `SERIAL_LINE_CONTROL` (3) | — | Decoded to LCR bits, `ValidDataMask` set, stored via a CAS loop; rejects invalid word length / stop-bit / parity combinations with `STATUS_INVALID_PARAMETER` |
| `IOCTL_SERIAL_GET_LINE_CONTROL` (21) | — | `SERIAL_LINE_CONTROL` | Decoded back from the stored LCR |
| `IOCTL_SERIAL_SET_TIMEOUTS` (7) | `SERIAL_TIMEOUTS` (20) | — | All-`MAXULONG` → `STATUS_INVALID_PARAMETER`; otherwise stored and used by `calculateReadTimers` |
| `IOCTL_SERIAL_GET_TIMEOUTS` (8) | — | `SERIAL_TIMEOUTS` | **Returns a zeroed struct** — it never calls `GetTimeouts()` (see §10.3) |
| `IOCTL_SERIAL_SET_MODEM_CONTROL` (38) | `ULONG` (4) | — | Stored only |
| `IOCTL_SERIAL_GET_MODEM_CONTROL` (37) | — | `ULONG` | Stored value |
| `IOCTL_SERIAL_GET_MODEMSTATUS` (26) | — | `ULONG` | Constant `SERIAL_CTS_STATE + SERIAL_DSR_STATE + SERIAL_DCD_STATE` (`0x10 + 0x20 + 0x80`) = `0xB0`; never reflects reality |
| `IOCTL_SERIAL_SET_FIFO_CONTROL` (39) | `ULONG` (4) | — | Stored only |
| `IOCTL_SERIAL_WAIT_ON_MASK` (18) | — | `ULONG` | Parks the request in the wait-mask queue (completing any previous parked request with `STATUS_UNSUCCESSFUL`); returns **without completing** the current request |
| `IOCTL_SERIAL_SET_WAIT_MASK` (17) | `ULONG` | — | Completes a parked wait-on-mask request with a zero mask and `STATUS_SUCCESS`; always `STATUS_SUCCESS` |
| `SET_QUEUE_SIZE` (2), `SET_DTR` (9), `SET_RTS` (12), `CLR_RTS` (13), `SET_XON` (15), `SET_XOFF` (14), `SET_CHARS` (23), `GET_CHARS` (22), `GET_HANDFLOW` (24), `SET_HANDFLOW` (25), `RESET_DEVICE` (11) | — | — | `STATUS_SUCCESS`, no state change, **no output written** even for the `GET_*` codes |
| **everything else** | — | — | `STATUS_INVALID_PARAMETER` |

Codes that fall into "everything else" and therefore **fail** today: `IOCTL_SERIAL_CLR_DTR` (10), `SET_BREAK_ON` (4), `SET_BREAK_OFF` (5), `IMMEDIATE_CHAR` (6), `GET_WAIT_MASK` (16), `PURGE` (19), `GET_COMMSTATUS` (27), `XOFF_COUNTER` (28), `GET_PROPERTIES` (29), `GET_DTRRTS` (30), `LSRMST_INSERT` (31 — named in `SerialGetIoctlName`, never handled). Note that `STATUS_INVALID_PARAMETER`, not `STATUS_INVALID_DEVICE_REQUEST`, is what a caller sees.

`IOCTL_SERIAL_LSRMST_INSERT` is the only code named in the pretty-printer that has no `case` in the handler; `IOCTL_SERIAL_CLR_DTR` is mapped to the string `"IOCTL_SERIAL_SET_DTR"` (copy-paste bug in the trace decoder). *(State as audited. Corrected 2026-12-25 in `ComPort/queue.cpp:350` and in the Rust port on review of PR #31 — see PLAN.md §M4 deviation 7.)*

### 6.3 GUIDs and identifiers

| Identifier | Value | Where |
|---|---|---|
| Device interface | `GUID_DEVINTERFACE_COMPORT` = `{86E0D1E0-8089-11D0-9CE4-08003E301F73}` | `device.cpp`, from `winioctl.h` |
| Device class | `GUID_DEVCLASS_PORTS` = `{4D36E978-E325-11CE-BFC1-08002BE10318}` (`Class=Ports`) | `htsvsp.inx`, `PortDeviceManager` |
| Hardware ID | `UMDF\HtsVsp` | INF, `vspControl`, `removeDriver.ps1` |
| Symbolic link | `\DosDevices\Global\COM<n>` (max 32 wchars) | `device.h`/`device.cpp` |
| DeviceMap key | `HARDWARE\DEVICEMAP\SERIALCOMM` | `device.h`/`device.cpp` |
| Device registry value | `DeviceType = 0x1b` (`FILE_DEVICE_SERIAL_PORT`), `AddReg` in INF | `htsvsp.inx` |
| Device property read | `PortName` (in the device hardware key) | `device.cpp`, `PortDeviceManager::getPortName` |
| `GUID_DEVINTERFACE_MODEM` | `{2c7089aa-2e0e-11d1-b114-00c04fc2aae4}` | only as a comment in `serial.h`; unused |

---

## 7. Data structures and layouts

Verified with `ctypes` (MSVC-compatible ABI): sizes and offsets below are computed, not estimated.

```c
struct HTS_VSP_CONFIG {            // size 260, align 2
    bool   closeConnections;       //  0
    bool   clientMode;             //  1
    USHORT port;                   //  2
    CHAR   address[256];           //  4
};

struct HTS_VSP_REPORT {            // size 88, align 8
    INT64 bytesWritten, bytesRead,          //  0,  8
          intervalTimerEvents, totalTimerEvents,   // 16, 24
          totalSocketEvents, sockReadEvents,       // 32, 40
          sockRecvData, readQueueEvents,           // 48, 56
          readDequeue, waitTimeouts;               // 64, 72
    DWORD traceLevel, waitUnits;               // 80, 84
};

SERIAL_LINE_CONTROL { UCHAR StopBits, Parity, WordLength; }   // size 3
SERIAL_TIMEOUTS    { ULONG ×5; }                              // size 20
SERIAL_BAUD_RATE   { ULONG BaudRate; }                        // size 4
```

`HTS_VSP_CONFIG` is passed **by value through the IOCTL buffer** (`RequestCopyToBuffer(&vspConfig, sizeof(vspConfig))` = 260 bytes) and `address` is filled by `strcpy_s` in `vspControl`, so the 256-byte limit and the exact offsets are part of the wire contract. `HTS_VSP_CONFIG` mixes `bool` (C++ `bool`, 1 byte) with `USHORT`, so a Rust `repr(C)` struct must use `u8`/`c_bool`, not `bool` with different size expectations, and `address` must be a NUL-terminated byte array, not a Rust `String`.

Driver-side context structs (`DEVICE_CONTEXT` 36 fields, `QUEUE_CONTEXT` with an embedded 1024-byte `Buffer` + `RING_BUFFER`, `REQUEST_CONTEXT` with `WDF_REQUEST_PARAMETERS`, `Buffer`, `Length`, `Information`, `QueueContext`, `WaitTimeouts`) are private implementation detail, not ABI.

Statistics counters are plain `INT64`/`ULONG` fields inside `DEVICE_CONTEXT.Stats`, mutated from `ClientThread`, `ServiceThread` and the IOCTL path **without synchronisation**; `IOCTL_HTSVSP_REPORT` reads them while the threads may be writing them.

---

## 8. External dependencies

**Libraries (driver)**, from the recorded link command line:
`WdfDriverStubUm.lib` (from `packages/Microsoft.Windows.WDK.x64.10.0.28000.2526/c/lib/wdf/umdf/x64/2.33/`), `ntdll.lib`, `mincore.lib` (project property), plus `Ws2_32.lib` injected by `#pragma comment(lib, "Ws2_32.lib")` in `network.h` (it therefore does not appear on the visible command line). Link flags: `/WX /SECTION:"INIT,d" /SUBSYSTEM:WINDOWS,10.00 /OPT:REF /OPT:ICF /DYNAMICBASE /NXCOMPAT /MANIFEST:NO`.

**Libraries (apps):** `OneCore.lib`, `Msports.lib`, `SetupApi.lib` (vspControl); `newdev.dll` loaded at runtime via `LoadLibrary` + `GetProcAddress`; `Ws2_32.lib` via pragma (FileTransfer); `gtest`/`gmock` 1.11.0 from NuGet (unitTest).

**Headers:** WDK UMDF (`wdf.h`, `WdfDriverStubUm`), `winioctl.h`, `ntddmodm.h`, `winsock2.h`/`ws2tcpip.h`, `dpfilter.h`; SDK `SetupAPI.h`, `devguid.h`, `infstr.h`, `msports.h`, `cfgmgr32.h`, `tchar.h`, `newdev.h`; bundled `cxxopts.hpp`.

**CRT:** the driver is compiled **without** `/MD` or `/MT` on the command line, i.e. default `/MT` — statically linked CRT in a UMDF DLL. The apps use `/MT` (`vspControl`, `FileTransfer`) and `/MD` (`unitTest`). The driver still uses the C++ runtime headers: `network.cpp` includes `<iostream>` and `<string>` and uses `std::string`/`std::to_string` for the port number; `/GR-` is set (no RTTI) and `/EHsc` is on.

**COM:** none. No `CoInitialize`, no `IUnknown`, no ATL/WRL anywhere in the repo. Device management uses SetupAPI/CfgMgr32 directly.

**Shared code:** `inc/htsvsp.h` is the only header shared between driver and control app — it includes `<windows.h>` and defines `bool`-bearing structs, so it is C++-only as written.

**Out-of-repo sibling:** `htsvsp.vcxproj` adds `..\clsocket\src` to the include path and lists `..\clsocket\src\Host.h`, `..\clsocket\src\StatTimer.h` and `..\test\cxxopts.hpp` as `ClInclude` items. No source file `#include`s any of them, `..\test\` does not exist, and the real `cxxopts.hpp` lives in `inc/`. `C:\Users\markr\localdocs\git\gitHub\clsocket` happens to exist on this machine as an unrelated checkout — the driver does **not** depend on it, but the path is stale and misleading.

**C++ that will not translate 1:1**
*Driver:* almost nothing — C-style code with POD structs, no classes, no STL containers, no exceptions thrown, no RAII. The exceptions are `std::string`/`std::to_string` in `network.cpp`, the `Trace`/`ASSERT` macros, three `WDF_DECLARE_CONTEXT_TYPE_WITH_NAME` macros, and the `goto Exit` cleanup idiom used throughout `DeviceConfigure`/`EvtDeviceCleanup`.

*Control app (relevant if it is also ported):* abstract interfaces with virtual destructors (`ISystemApi`), inheritance (`DeviceManager` → `SoftwareDeviceManager` → `PortDeviceManager`), `std::function`/`std::bind`/`std::placeholders` for callbacks, `std::vector`/`std::list`/`std::string`, `std::ostringstream` with `std::hex`/`std::setw`, `std::transform` + lambdas, `std::filesystem`, `std::format` + `std::chrono` (FileTransfer only, C++20), `std::mutex` + `lock_guard` (Logger), RAII handle wrappers (`HDevInfoHandle`, `RegKeyHandle`, `ModuleHandle` — note `ModuleHandle::operator=` calls the global `FreeLibrary` instead of `_api->FreeLibrary`), and exception-based option parsing (cxxopts) caught in `main`.

---

## 9. Build configuration

### 9.1 Targets

| Project | Platforms | Toolset | Notes |
|---|---|---|---|
| `htsVsp` | `Debug|ARM64`, `Release|ARM64`, `Debug|x64`, `Release|x64` | `WindowsUserModeDriver10.0` (MSVC 14.52 / v145) | `/W4 /WX`, `/Qspectre`, `/guard:cf`, `/GS`, `/Oy-`, `/Ox /Os`, `/Zp8`, `/Gz` (default `__stdcall`), `/Zc:wchar_t-`, `/GR-`, `/EHsc`; `Driver_SpectreMitigation Spectre`; `/DriverSign FileDigestAlgorithm sha256` |
| `vspControl` | x64, ARM64 | v145, `stdcpp20` | `/MT`, Console; `ARM64` configurations are mapped to `x64` in the solution |
| `unitTest` | **Win32/x64 only** | v145, `stdcpp17` | `/MD`; solution maps ARM64 → x64 |
| `FileTransfer` | **x64 only** | v145, `stdcpp20` | `/MT`; solution maps ARM64 → x64 |

Per-configuration UMDF macros: the two **x64** configurations set `UMDF_VERSION_MINOR 33` and `UMDF_MINIMUM_VERSION_REQUIRED 31`; the two **ARM64** configurations set neither, so MSBuild/WDK defaults apply and the recorded ARM64 compile line carries `/D UMDF_VERSION_MAJOR=2 /D UMDF_VERSION_MINOR=15` with **no** `UMDF_MINIMUM_VERSION_REQUIRED`. The ARM64 package therefore declares UMDF 2.15 and a lower minimum than the x64 package — an unintentional asymmetry that the port must not copy silently.

Debug adds `/D DBG=1 /D MSC_NOOPT /D DEPRECATE_DDK_FUNCTIONS=1`; Release adds none of them. This is what makes `#if DBG` pick `TRACE_LEVEL_INFO` in Debug and `TRACE_LEVEL_ERROR` in Release.

Common defines: `WIN32_LEAN_AND_MEAN=1`, `WINVER=0x0A00`, `_WIN32_WINNT=0x0A00`, `WINNT=1`, `NTDDI_VERSION=0xA000012`, `_UNICODE`/`UNICODE`, `_WINDLL`, `_WIN64`, `AMD64`, `UMDF_USING_NTSTATUS`.

Include paths: `$(DDK_INC_PATH)\wdm` (resolves to the *KM* WDM directory), `..\inc`, `..\clsocket\src`.

### 9.2 How it is built

* Entry point is the submodule script: `.\BuildTools\build.ps1 -toolset VS2026 -configurations Release -platforms x64` (defaults: `-toolset EWDK`, `-target Build`). The script restores NuGet (`packages.config` → `packages/`), locates the WDK/SDK from the NuGet packages imported by `directory.build.props`, generates version files (`versionfiles.ps1` via the `VersionFiles` target in `htsCommon.targets`), builds through MSBuild, then optionally runs CodeQL (`-codeql -codeqlSuite mustrun`) and produces a driver verification log (`-dvl`).
* Output directory is set by `htsCommon.props`: `$(ProjectRootPath)/bin/$(Configuration)/$(Platform)/`. The driver, its stamped INF and the catalog land in a project-named subfolder: `bin/Release/x64/htsVsp/{HtsVsp.dll, htsvsp.inf, htsvsp.cat}`, with `HtsVsp.cer` alongside in `bin/Release/x64/`.
* Version stamping: `inc/version.props` (1.0.0) + `inc/buildnumber.props` (`BuildNumber`, generated per build; currently 84) → `BuildVerString 1.0.0.84`, passed to `versionfiles.ps1`; `htsCommon.props` sets `Inf TimeStamp`/`SpecifyDriverVerDirectiveVersion` when `BuildNumber != 0`. The `.inx` itself carries `DriverVer=03/25/2005,0.0.0.1` as the checked-in placeholder.
* Catalog: `Inf2Cat /os:10_x64 /driver:<outdir>` then `DrvCat /set WdkVersion …`. Build log confirms `Exported Certificate: …/HtsVsp.cer` from the MSBuild `DriverSign` step.
* Constant symbols: `htsCommon.targets` has `StoreSymbols` (symstore + `sympath.json`) and `SignCabs` (cab signing) targets, both conditional on properties this project does not set (`symjson` is picked up from `sympath.json` if present, so `StoreSymbols` *would* run on a machine that has that file).
* Signing: two independent mechanisms — (a) MSBuild `DriverSign` on the project, which signed `htsvsp.cat` with `/ph /fd sha256 /sha1 F44B423E1019CC0D5B4A4391AE47EE4AA1C29CDA` in the recorded build; (b) `BuildTools/signobject.ps1 -configFile signing.json` using the thumbprint `7b2da42f69389952e78b47b1c8ddb4837a148d68`. The two thumbprints differ; which certificate is authoritative, and whether test-signing mode is enabled on target machines, is **unknown, needs investigation** (README explicitly leaves this open: "TBD: do self signed certs require test mode?").
* CI: `.github/workflows/wdkbuild.yml` (Debug/x64, nuget restore, `build.ps1`, runs `App/unitTest/x64/Debug/unitTest.exe --gtest_output=xml`, archives `logs/**/*.log` and `bin/**/*.*`) and `.github/workflows/codeql-driver.yml` (CodeQL CLI install, `build.ps1 -jsonFile .\codeql.build.json`, archives `logs/codeql/*.sarif` and `*.DVL.XML`). Note `codeql.build.json` pins toolset `VS2026` and Release/x64 only.

### 9.3 How it is deployed

1. Copy `HtsVsp.dll`, `htsvsp.inf`, `htsvsp.cat` to a directory on the target.
2. `vspControl --install .\htsvsp.inf` → `SoftwareDeviceManager::installDriver`: `SetupDiCreateDeviceInfoList` → `SetupDiCreateDeviceInfo("PORTS")` → set `SPDRP_HARDWAREID = "UMDF\HtsVsp"` → `DIF_REGISTERDEVICE` → `UpdateDriverForPlugAndPlayDevicesA(INSTALLFLAG_FORCE)` → dump the software/hardware keys.
3. `vspControl --addDevice` → same, but `DiInstallDevice` instead of the INF update.
4. Uninstall: `vspControl --uninstall .\htsvsp.inf` → `DIF_REMOVE` for every matching device, then `SetupUninstallOEMInf(SUOI_FORCEDELETE)` for each `InfPath` found in the driver key. `ComPort/removeDriver.ps1` does the same with `pnputil`.
5. Runtime: `vspControl --client|--server --port n [--ipaddress a.b.c.d]` configures the network side over `IOCTL_HTSVSP_CONFIGURE`. The driver itself has no persistent configuration — every setting is lost on reinstall/re-enumeration, and no service/registry autostart exists.

---

## 10. Behavioural facts the port must reproduce (or consciously drop)

These are read from the code, not inferred; each is a candidate decision for the plan.

1. **`EvtDriverContextCleanup` is never registered.** `DriverEntry` builds `attributes` with `EvtCleanupCallback = EvtDriverContextCleanup`, then passes `WDF_NO_OBJECT_ATTRIBUTES` to `WdfDriverCreate`. Consequence: `WinSockCleanup()` is never called on unload; the `WSAStartup` reference count is only released when the host process exits. `EvtDriverContextCleanup`'s trace is dead code.
2. **`DeviceConfigure` leaks state on partial failure** — every failure path `goto Exit` after some events/timers are created; the cleanup callback does run later, so this is benign only because `EvtDeviceCleanup` tolerates NULL handles.
3. **`IOCTL_SERIAL_GET_TIMEOUTS` returns zeros**, not the stored timeouts (`GetTimeouts()` is never called; the local `SERIAL_TIMEOUTS` stays zero-initialised).
4. **`IOCTL_SERIAL_WAIT_ON_MASK` never completes with a mask**; a parked request is only ever completed with `STATUS_UNSUCCESSFUL` (superseded) or `STATUS_SUCCESS`+zero mask (on `SET_WAIT_MASK`). No modem-status or line-status events are ever signalled.
5. **Unimplemented serial IOCTLs return `STATUS_INVALID_PARAMETER`**, including `GET_COMMSTATUS`, `PURGE`, `CLR_DTR`, `SET_BREAK_ON/OFF`, `GET_PROPERTIES`, `GET_DTRRTS`, `IMMEDIATE_CHAR`, `XOFF_COUNTER`, `GET_WAIT_MASK`.
6. **The ring buffer is dead code at runtime.** `RingBufferInitialize` is called from `QueueCreate`; `RingBufferWrite` is only reachable from `QueueProcessWriteBytes`, which nothing calls; `RingBufferRead`, `RingBufferGetAvailableData`, `RingBufferGetAvailableSpace` have no callers. The AT-command state machine (`QueueProcessWriteBytes`, `CommandMatchState`, `ConnectCommand`, `CurrentlyConnected`, `ConnectionStateChanged`) is likewise unreachable. All 338 lines of `ringbuffer.cpp` except `RingBufferInitialize` can be dropped without behaviour change.
7. **`EvtIoWrite` always completes `STATUS_SUCCESS` with information = `Length`**, even when there is no connected socket (data silently discarded): `WinSockSend` returns `NO_ERROR` unconditionally.
8. **Read completion is decided by a 500 ms poll.** With no serial timeouts set, `WaitUnits` (default 3) consecutive 500 ms waits complete the read with `STATUS_TIMEOUT` and 0 bytes. With an interval timer set, the read completes with whatever arrived if `BytesFromLastRead == 0`; with a total timer, `STATUS_CANCELLED` is returned (**not** `STATUS_TIMEOUT`) carrying the bytes received so far.
9. **`TerminateThread(deviceContext->ThreadEvent, 1)`** in `CleanupNetwork` is called with the *event* handle where the thread handle was intended — an obvious bug that only fires when the 5 s `WaitForSingleObject` fails.
10. **`ClientThread` also calls `WdfRequestMarkCancelableEx` / `WdfRequestUnmarkCancelable` / `WdfIoQueueRetrieveNextRequest` from a non-WDF thread**, i.e. WDF request disposition is managed off the callback path. Any Rust design that models requests by ownership will have to reproduce (or deliberately replace) this.
11. **`IOCTL_HTSVSP_SET_LOGLEVEL` accepts 0–3 but the `htsvsp.h` comment says "0 is log everything"** — with `Trace(level) if (level <= TraceLevel)`, level 0 means *errors only*. The comment is wrong; the semantics are "0 = quietest".
12. **`GetLastError()`/`WSAGetLastError()` values are reported as `STATUS_*`** — `ConfigureClient`/`ConfigureService` return `STATUS_SUCCESS`/`STATUS_UNSUCCESSFUL`, so the caller cannot see why it failed beyond the trace log.
13. **`DeviceContext->Stats` is written from multiple threads with no interlock** and read by `IOCTL_HTSVSP_REPORT`.
14. **`serial.h` defines `SERIAL_*` bit masks that duplicate `ntddser.h`** and pulls in `ntddmodm.h` only for `GUID_DEVINTERFACE_MODEM` (which is not used).

---

## 11. Unknowns — needs investigation

| # | Unknown | Why it matters |
|---|---|---|
| 1 | Which signing certificate is authoritative (`DriverSign` thumbprint `F44B…` vs `signing.json` `7b2d…`), and whether target machines run in test-signing mode | Deployment, and whether a Rust rebuild can reuse the existing INF/catalog pipeline |
| 2 | Whether `ComPort/installDriver.ps1` / `removeDriver.ps1` are used at all (both are gitignored, and `installDriver.ps1` has syntax errors and undefined variables) | They are the only devcon-based install path; README documents `vspControl --install` instead |
| 3 | Whether the INF's `UmdfHostProcessSharing = ProcessSharingDisabled` (present only in `VirtualSerial_Install_Win11.NT.Wdf`) differs in effect from the Win10 section that omits it | Host sharing changes isolation and lifetime once the driver is rewritten |
| 4 | Whether WinDbg (the only tested consumer) ever issues the IOCTLs that currently fail (§10.5) | Decides whether the Rust port must implement them or preserve the failures |
| 5 | Actual runtime CPU cost of the 500 ms polling read loop on the target workloads | Justifies (or not) replacing the polling design with async I/O in Rust |
| 6 | Whether `Trace`/`DbgPrintEx` output is collected anywhere (no `.wprp`/ETW, no WPP in the build) | Tracing strategy for the Rust port |
| 7 | Whether `DeviceManager::findHwIds` is used anywhere (defined, never called from what is in the repo) | Dead-code scope for any control-app port |
| 8 | Unit-test coverage reality: `unitTest.vcxproj` has no `packages.config` of its own (the `None Include` names one that does not exist in `App/unitTest/`) yet imports `$(SolutionDir)\packages\gmock.1.11.0\…` | Whether the tests can still be restored/built from a clean clone |

---

## 12. Conversion hot spots

Ordered by how much design work, not code volume, they imply.

1. **The threading model.** Two raw `CreateThread` loops own the read path and drive WDF (`WdfIoQueueRetrieveNextRequest`, `WdfRequestMarkCancelableEx`, `WdfRequestComplete*`) from outside any WDF callback, waking on a hand-built six-handle `WSAWaitForMultipleEvents`. Rust will want an ownership story (`Arc`/`Mutex`/channel) or a redesign around WDF callbacks + `WdfWorkItem`; either way the C++ interleaving (500 ms poll, `WaitUnits`, cancel-event race) has to be preserved or explicitly re-specified.
2. **Manual-queue request lifetime across threads.** A `WDFREQUEST` parked in a manual queue, marked cancelable from another thread, then completed with a buffer the request object owns (`WdfRequestRetrieveOutputBuffer` into `requestContext->Buffer`). Encoding "map a WDFREQUEST to a Rust object with a lifetime and a cancellation path" without aliasing or double-completion is the core unsafe-Rust design problem here.
3. **Two WDF timers used purely as event sources.** `WdfTimerCreate` + `AutomaticSerialization` + `SetEvent` reproduces POSIX-style timed waits. In Rust these become either `WaitForMultipleObjects`-equivalent waits or a redesign around `tokio`/`WdfTimer` callbacks — but the serial read-timeout algorithm (`calculateReadTimers`' MAXULONG special cases, `os2ssreturn`, `crunchDownToOne`) must be reproduced exactly, including the `STATUS_CANCELLED`-vs-`STATUS_TIMEOUT` oddity.
4. **IOCTL buffer semantics.** Everything is `METHOD_BUFFERED` with fixed-size struct copies (`HTS_VSP_CONFIG` = 260 bytes, `HTS_VSP_REPORT` = 88 bytes, `SERIAL_*` structs) and several handlers write nothing while returning success. The Rust port needs `repr(C)` mirrors with compiler-verified sizes/offsets, plus a decision per IOCTL to preserve or fix the current (sometimes wrong) output.
5. **Winsock + UMDF coexistence.** `WSAStartup` in `DriverEntry` and no `WSACleanup` on unload, blocking `connect`/`accept`/`send`/`recv` on driver threads, `WSAEventSelect`, `TCP_NODELAY` after `WSAEventSelect` — a Rust port must decide whether to keep blocking Winsock (needs threads + a compatible error model) or move to async I/O (needs an executor inside a UMDF host process, with host teardown semantics).
6. **Shared `HTS_VSP_CONFIG` ABI.** A C++ header with `bool` fields and a 256-byte `char[]`, consumed by both driver and control app via `strcpy_s`. A Rust rewrite must either keep the header as the single source of truth (bindgen or hand-written `repr(C)`) or introduce a versioned contract — and must not accidentally change struct layout or the 260-byte copy size.
7. **Registry/Unicode string handling.** `UNICODE_STRING` with `DECLARE_UNICODE_STRING_SIZE`, manual `wcscpy_s`/`wcscat_s` into a 32-wchar buffer, `WdfRegistryQueryUnicodeString`, and the `HARDWARE\DEVICEMAP\SERIALCOMM` write/remove pair (including deleting the key on cleanup). In Rust this means raw `UNICODE_STRING` construction with capacity checks and correct cleanup on every error path — and the current code's `STATUS_BUFFER_OVERFLOW` guard is the only thing standing between the port and a buffer overrun.
8. **Build/toolchain parity.** `windows-drivers-rs` must reproduce: UMDF 2.33 / min 2.31, `/Qspectre` + CFG + `/GS`, static CRT, `WdfDriverStubUm.lib` linkage, INF stamping/versioning (`BuildTools` + `stampinf`), Inf2Cat, and the two signing paths. The INF, catalog and install/uninstall tooling stay C/C++/PowerShell regardless of what happens to the driver code.
9. **Dead code that must be recognised as dead, not ported.** `ringbuffer.cpp` (5 functions, only `Initialize` reachable), `QueueProcessWriteBytes` and the whole AT-command state machine, `QueueProcessSet/GetLineControl`'s caller-visible behaviour vs. `SET/GET_LINE_CONTROL`'s decode rules, `EvtDriverContextCleanup`, `DeviceManager::findHwIds`. Porting these would add surface without behaviour — but deleting them is a product decision.
10. **Cancellation and teardown ordering.** `EvtDeviceCleanup` closes sockets, stops timers (with wait), closes five HANDLEs and deletes the DeviceMap key, while the driver's own threads may still be running (`CleanupNetwork` sets `TerminateThread` and waits 5 s, then `TerminateThread`s). In Rust, the equivalent is a shutdown protocol that the borrow checker will force you to design properly — the C++ has no such protocol.

---

### Cross-references

* `02-toolchain-and-api-notes.md` — `windows-drivers-rs` capabilities, WDF-to-Rust API mapping, smoke-test result.
* `03-baseline.md` — measured behaviour of the C++ driver (build, install, IOCTL/throughput baseline).
* `PLAN.md` — the scoped conversion plan that consumes this inventory.
