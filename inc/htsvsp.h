#pragma once
#include <windows.h>

#define VSP_CODE_BASE 200


// no data in either direction. returns success if this port is a htsvsp port.
#define IOCTL_HTSVSP_IDENTIFY  CTL_CODE(FILE_DEVICE_SERIAL_PORT,VSP_CODE_BASE,METHOD_BUFFERED,FILE_ANY_ACCESS)

// input is a HST_VSP_CONFIG structure defining the role and network address of the port
// no output
// returns success if configuration succeeded, else an error.
// 
#define IOCTL_HTSVSP_CONFIGURE  CTL_CODE(FILE_DEVICE_SERIAL_PORT,VSP_CODE_BASE + 1,METHOD_BUFFERED,FILE_ANY_ACCESS)

// input is a DWORD that sets the trace log level for the driver. 0 is log everything.
#define IOCTL_HTSVSP_SET_LOGLEVEL  CTL_CODE(FILE_DEVICE_SERIAL_PORT,VSP_CODE_BASE + 2,METHOD_BUFFERED,FILE_ANY_ACCESS)

// output is a DWORD is the current trace log level. 0 is log everything.
#define IOCTL_HTSVSP_GET_LOGLEVEL  CTL_CODE(FILE_DEVICE_SERIAL_PORT,VSP_CODE_BASE + 3,METHOD_BUFFERED,FILE_ANY_ACCESS)

// output is a HTS_VSP_STATS object
#define IOCTL_HTSVSP_REPORT  CTL_CODE(FILE_DEVICE_SERIAL_PORT,VSP_CODE_BASE + 4,METHOD_BUFFERED,FILE_ANY_ACCESS)

// output is a DWORD
#define IOCTL_HTSVSP_GET_WAIT_UNITS  CTL_CODE(FILE_DEVICE_SERIAL_PORT,VSP_CODE_BASE + 5,METHOD_BUFFERED,FILE_ANY_ACCESS)

// input is a DWORD
#define IOCTL_HTSVSP_SET_WAIT_UNITS  CTL_CODE(FILE_DEVICE_SERIAL_PORT,VSP_CODE_BASE +6,METHOD_BUFFERED,FILE_ANY_ACCESS)

struct HTS_VSP_CONFIG
{
	bool closeConnections; // if true close all connections and stop the service.
	bool clientMode;	   // if true sets to client mode else service mode.
	USHORT port;           // service port number
	CHAR   address[256];   // client: server address (domain name or ip address.)
	                       // service: 0 (INADDR_ANY) for all addresses or a specific network.
};
typedef HTS_VSP_CONFIG* PHTS_VSP_CONFIG;

struct HTS_VSP_REPORT
{
	INT64   bytesWritten;     // total bytes sent
	INT64   bytesRead;        // total bytes recv.
	INT64   intervalTimerEvents;
	INT64   totalTimerEvents;
	INT64   totalSocketEvents;
	INT64   sockReadEvents;   // socket read event signaled.
	INT64   sockRecvData;     // socket recv has data.
	INT64   readQueueEvents;  // queue ready event signalled
	INT64   readDequeue;      // request dequeued
	INT64   waitTimeouts;

	DWORD   traceLevel;
	DWORD   waitUnits;

	//
	// Transport lifecycle counters (t_3a240c30, F8/F9). Appended after the
	// original fields so the first 12 stay byte-identical; a client built
	// against an older header gets STATUS_BUFFER_TOO_SMALL from
	// IOCTL_HTSVSP_REPORT rather than a truncated read.
	//
	INT64   peerDisconnects;        // peer close / broken connection seen by the read path
	INT64   reconnects;             // client-mode re-connects that succeeded
	INT64   reconnectGiveUps;       // client-mode re-connect series that ran out of attempts
	INT64   readsNoTransport;       // reads completed immediately: no live transport
	INT64   queueDrains;            // requests cancelled by a queue drain
	INT64   fileCleanups;           // EvtFileCleanup invocations
	INT64   transportState;         // HTS_VSP_TRANSPORT_* (last observed)
};
typedef HTS_VSP_REPORT* PHTS_VSP_REPORT;

//
// Transport state (deviceContext->TransportState). Reads are only queued while
// the port can still deliver data; in every other state a read is completed
// immediately with STATUS_DEVICE_NOT_CONNECTED instead of pending for ever.
//
#define HTS_VSP_TRANSPORT_NONE      0   // never configured, or gave up re-connecting
#define HTS_VSP_TRANSPORT_SERVICE   1   // listening; a peer may still arrive
#define HTS_VSP_TRANSPORT_CLIENT_UP 2   // client mode, connected
#define HTS_VSP_TRANSPORT_CLIENT_DOWN 3 // client mode, between attempts

