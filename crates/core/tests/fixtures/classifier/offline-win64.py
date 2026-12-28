"""Deny and report Winsock/DNS API entry in a spawned Windows x64 process tree."""
import ctypes as c
from ctypes import wintypes as w
import os
import subprocess
import sys

k = c.WinDLL("kernel32", use_last_error=True)
PTR = c.c_void_p
SIZE = c.c_size_t

def api(name, result, *args):
    f = getattr(k, name)
    f.restype = result
    f.argtypes = list(args)
    return f

class Startup(c.Structure):
    _fields_ = [("cb", w.DWORD), ("reserved", PTR), ("desktop", PTR), ("title", PTR),
                ("x", w.DWORD), ("y", w.DWORD), ("xs", w.DWORD), ("ys", w.DWORD),
                ("xc", w.DWORD), ("yc", w.DWORD), ("fill", w.DWORD), ("flags", w.DWORD),
                ("show", w.WORD), ("reserved2", w.WORD), ("metadata", PTR),
                ("stdin", PTR), ("stdout", PTR), ("stderr", PTR)]

class ProcessInfo(c.Structure):
    _fields_ = [("process", PTR), ("thread", PTR), ("pid", w.DWORD), ("tid", w.DWORD)]

class Event(c.Structure):
    _fields_ = [("kind", w.DWORD), ("pid", w.DWORD), ("tid", w.DWORD), ("data", c.c_uint64 * 22)]

create = api("CreateProcessW", w.BOOL, w.LPCWSTR, w.LPWSTR, PTR, PTR, w.BOOL, w.DWORD,
             PTR, w.LPCWSTR, c.POINTER(Startup), c.POINTER(ProcessInfo))
wait = api("WaitForDebugEvent", w.BOOL, c.POINTER(Event), w.DWORD)
resume = api("ContinueDebugEvent", w.BOOL, w.DWORD, w.DWORD, w.DWORD)
close = api("CloseHandle", w.BOOL, PTR)
path_for = api("GetFinalPathNameByHandleW", w.DWORD, PTR, w.LPWSTR, w.DWORD, w.DWORD)
load = api("LoadLibraryExW", PTR, w.LPCWSTR, PTR, w.DWORD)
symbol = api("GetProcAddress", PTR, PTR, c.c_char_p)
write = api("WriteProcessMemory", w.BOOL, PTR, PTR, PTR, SIZE, c.POINTER(SIZE))
flush = api("FlushInstructionCache", w.BOOL, PTR, PTR, SIZE)
terminate = api("TerminateProcess", w.BOOL, PTR, w.UINT)

watched = {
    "ws2_32.dll": "socket WSASocketA WSASocketW connect WSAConnect WSAConnectByNameA WSAConnectByNameW "
                 "getaddrinfo GetAddrInfoW GetAddrInfoExA GetAddrInfoExW gethostbyname gethostbyaddr "
                 "sendto WSASendTo accept WSAAccept bind listen",
    "dnsapi.dll": "DnsQuery_A DnsQuery_W DnsQuery_UTF8 DnsQueryEx",
    "mswsock.dll": "ConnectEx AcceptEx",
    "winhttp.dll": "WinHttpConnect WinHttpSendRequest",
    "wininet.dll": "InternetConnectA InternetConnectW InternetOpenUrlA InternetOpenUrlW",
}
modules = {}
processes = {}
breakpoints = {}
path_buffer = c.create_unicode_buffer(32768)
trap = c.create_string_buffer(b"\xcc")

def check(ok):
    if not ok:
        raise c.WinError(c.get_last_error())

def install(pid, handle, base):
    if not handle or not path_for(handle, path_buffer, len(path_buffer), 0):
        return
    path = path_buffer.value
    dll = os.path.basename(path).lower()
    if dll not in watched:
        return
    if dll not in modules:
        local = load(path, None, 1)
        check(local)
        offsets = {}
        for name in watched[dll].split():
            address = symbol(local, name.encode("ascii"))
            if address and 0 < address - local < 2 ** 24:
                offsets[address - local] = name
        if not offsets:
            raise RuntimeError(f"No exported hooks in {dll}")
        modules[dll] = offsets
    for offset, name in modules[dll].items():
        address = base + offset
        check(write(processes[pid], address, trap, 1, None))
        check(flush(processes[pid], address, 1))
        breakpoints[pid, address] = dll + "!" + name
    print(f"ARM pid={pid} dll={dll} exports={len(modules[dll])}", flush=True)

def run(args):
    startup = Startup()
    startup.cb = c.sizeof(startup)
    process = ProcessInfo()
    command = c.create_unicode_buffer(subprocess.list2cmdline(args))
    check(create(args[0], command, None, None, False, 0x00000001, None, None,
                 c.byref(startup), c.byref(process)))  # DEBUG_PROCESS, including descendants
    close(process.thread)
    root_status = None
    blocked = False
    event = Event()
    while root_status is None or processes:
        check(wait(c.byref(event), 90_000))
        pid, tid = event.pid, event.tid
        disposition = 0x00010002
        if event.kind == 3:
            processes[pid] = event.data[1]
            if event.data[0]:
                close(event.data[0])
        elif event.kind == 6:
            handle, base = event.data[:2]
            if handle:
                try:
                    install(pid, handle, base)
                finally:
                    close(handle)
        elif event.kind == 1:
            code = event.data[0] & 0xffffffff
            address = event.data[2]
            label = breakpoints.get((pid, address))
            if code == 0x80000003 and label:
                print(f"DENIED_NETWORK_ATTEMPT pid={pid} api={label}", flush=True)
                blocked = True
                for target in processes.values():
                    terminate(target, 99)
            elif code not in (0x80000003, 0x4000001f):
                disposition = 0x80010001
        elif event.kind == 5:
            processes.pop(pid, None)
            if pid == process.pid:
                root_status = event.data[0] & 0xffffffff
        check(resume(pid, tid, disposition))
    close(process.process)
    print(f"NETWORK_ATTEMPTS={int(blocked)} TARGET_EXIT={root_status}", flush=True)
    return 99 if blocked else root_status

if __name__ == "__main__":
    sys.exit(run(sys.argv[1:]))
