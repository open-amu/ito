// Run in a new private directory. The only shared memory is the barrier.
// Each worker targets its own range through its own synchronous file handle.
#define WIN32_LEAN_AND_MEAN
#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <winioctl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { THREADS = 8, SLOT = 1 << 20, TOTAL = THREADS * SLOT, TIMEOUT = 15000 };
#define KILLED 0x49544fU
static HANDLE owner;
static int iteration;
static unsigned char buffers[THREADS][SLOT], first[TOTAL], after[TOTAL];
struct barrier {
    volatile LONG ready, start, active, wrote, release, released, again, done, error;
    int control;
};
static struct barrier *gate;

__declspec(noreturn) static void fail(const char *where, DWORD error) {
    if (owner) {
        TerminateProcess(owner, 99);
        WaitForSingleObject(owner, TIMEOUT);
    } else if (gate) {
        InterlockedExchange(&gate->error, 1);
    }
    fprintf(stderr, "trial=%d %s error=%lu\n", iteration, where, error);
    fflush(stderr);
    ExitProcess(97);
}

#define CHECK(expr) do { if (!(expr)) fail(#expr, GetLastError()); } while (0)
#define REQUIRE(expr) do { if (!(expr)) fail(#expr, 0); } while (0)
#define LOAD(field) InterlockedCompareExchange(&gate->field, 0, 0)
#define SIGNAL(field) InterlockedExchange(&gate->field, 1)

static void progress(ULONGLONG start) {
    REQUIRE(!LOAD(error) && GetTickCount64() - start < TIMEOUT);
    if (owner) REQUIRE(WaitForSingleObject(owner, 0) == WAIT_TIMEOUT);
    SwitchToThread();
}

static HANDLE open_file(const wchar_t *name, DWORD mode) {
    HANDLE file = CreateFileW(name, GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, mode,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    return file;
}

static BOOL try_lock(HANDLE file) {
    OVERLAPPED pos = {0};
    if (LockFileEx(file, LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                   0, MAXDWORD, MAXDWORD, &pos)) return TRUE;
    CHECK(GetLastError() == ERROR_LOCK_VIOLATION);
    return FALSE;
}

static DWORD WINAPI writer(LPVOID arg) {
    DWORD slot = (DWORD)(ULONG_PTR)arg;
    HANDLE file = open_file(L"payload", OPEN_EXISTING);
    ULONGLONG start = GetTickCount64();
    for (unsigned turn = 1; turn <= 128; ++turn) {
        OVERLAPPED pos = {0};
        pos.Offset = SLOT * slot;
        DWORD bytes;
        memset(buffers[slot], (int)turn, SLOT);
        InterlockedIncrement(&gate->active);
        CHECK(WriteFile(file, buffers[slot], SLOT, &bytes, &pos));
        InterlockedDecrement(&gate->active);
        REQUIRE(bytes == SLOT);
        if (turn == 1 || turn % 16 == 0 || gate->control)
            CHECK(FlushFileBuffers(file));
        if (turn == 1) {
            InterlockedIncrement(&gate->ready);
            if (gate->control) {
                if (slot != 0) return 0;
                while (!LOAD(again)) progress(start);
            } else {
                while (!LOAD(start)) progress(start);
            }
        } else if (turn == 2) {
            InterlockedIncrement(&gate->wrote);
            if (gate->control) {
                SIGNAL(done);
                return 0;
            }
        }
    }
    fail("worker exceeded write budget", 0);
}

static void run_owner(HANDLE map) {
    gate = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, sizeof(*gate));
    CHECK(gate);
    HANDLE held = open_file(L"life", OPEN_EXISTING);
    REQUIRE(try_lock(held));
    for (ULONG_PTR i = 0; i < THREADS; ++i) {
        HANDLE thread = CreateThread(NULL, 0, writer, (LPVOID)i, 0, NULL);
        CHECK(thread);
        CHECK(CloseHandle(thread));
    }
    ULONGLONG start = GetTickCount64();
    if (gate->control) {
        while (!LOAD(release)) progress(start);
        CHECK(CloseHandle(held));
        SIGNAL(released);
    }
    // Never finish normally. Limit lifetime if the supervisor disappears.
    HANDLE watchdog = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(watchdog);
    WaitForSingleObject(watchdog, TIMEOUT);
    fail("owner timeout", 0);
}

static void snapshot(HANDLE file, unsigned char *data) {
    OVERLAPPED pos = {0};
    DWORD bytes;
    CHECK(ReadFile(file, data, TOTAL, &bytes, &pos));
    REQUIRE(bytes == TOTAL);
}

static int trial(const wchar_t *exe, HANDLE map, HANDLE next, HANDLE payload, int control) {
    memset(gate, 0, sizeof(*gate));
    gate->control = control;
    wchar_t args[64];
    REQUIRE(swprintf_s(args, 64, L"late-writes %llu", (unsigned long long)(ULONG_PTR)map) > 0);
    STARTUPINFOW si = {0};
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi;
    CHECK(CreateProcessW(exe, args, NULL, NULL, TRUE, CREATE_NO_WINDOW, NULL, NULL, &si, &pi));
    owner = pi.hProcess;
    CHECK(CloseHandle(pi.hThread));
    ULONGLONG start = GetTickCount64();
    while (LOAD(ready) != THREADS) progress(start);
    REQUIRE(!try_lock(next));
    REQUIRE(WaitForSingleObject(owner, 0) == WAIT_TIMEOUT);
    if (control) {
        SIGNAL(release);
        while (!LOAD(released)) progress(start);
    } else {
        SIGNAL(start);
        while (LOAD(wrote) != THREADS || LOAD(active) < 2) progress(start);
        CHECK(TerminateProcess(owner, KILLED));
    }
    while (!try_lock(next)) REQUIRE(GetTickCount64() - start < TIMEOUT);
    DWORD observed = WaitForSingleObject(owner, 0);
    if (control) {
        REQUIRE(observed == WAIT_TIMEOUT);
    } else if (observed != WAIT_OBJECT_0) {
        REQUIRE(observed == WAIT_TIMEOUT);
        REQUIRE(WaitForSingleObject(owner, TIMEOUT) == WAIT_OBJECT_0);
        REQUIRE(WaitForSingleObject(owner, 0) == WAIT_OBJECT_0);
    }
    snapshot(payload, first);
    if (control) {
        SIGNAL(again);
        while (!LOAD(done)) progress(start);
        CHECK(TerminateProcess(owner, KILLED));
        REQUIRE(WaitForSingleObject(owner, TIMEOUT) == WAIT_OBJECT_0);
    }
    DWORD code;
    CHECK(GetExitCodeProcess(owner, &code));
    REQUIRE(code == KILLED && !LOAD(error));
    CHECK(CloseHandle(owner));
    owner = NULL;
    CHECK(FlushFileBuffers(payload));
    HANDLE independent = open_file(L"payload", OPEN_EXISTING);
    snapshot(independent, after);
    if (!control && memcmp(first, after, TOTAL)) fail("LATE WRITE AFTER EXIT AND LOCK", 0);
    if (control) {
        memset(buffers[0], 1, SLOT);
        REQUIRE(!memcmp(first, buffers[0], SLOT));
        memset(buffers[0], 2, SLOT);
        REQUIRE(!memcmp(after, buffers[0], SLOT) && !memcmp(first + SLOT, after + SLOT, TOTAL - SLOT));
    }
    // Check again after a fresh flush and through the original reader.
    CHECK(FlushFileBuffers(independent));
    snapshot(payload, first);
    if (memcmp(first, after, TOTAL)) fail("LATE WRITE ON SECOND CHECK", 0);
    CHECK(CloseHandle(independent));
    OVERLAPPED pos = {0};
    CHECK(UnlockFileEx(next, 0, MAXDWORD, MAXDWORD, &pos));
    return observed == WAIT_TIMEOUT;
}

int wmain(int argc, wchar_t **argv) {
    if (argc == 2) run_owner((HANDLE)(ULONG_PTR)_wcstoui64(argv[1], NULL, 10));
    REQUIRE(argc == 1 && sizeof(void *) == 8);
    HANDLE token;
    TOKEN_ELEVATION elevation;
    DWORD bytes;
    CHECK(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token));
    CHECK(GetTokenInformation(token, TokenElevation, &elevation, sizeof(elevation), &bytes));
    REQUIRE(!elevation.TokenIsElevated);
    CHECK(CloseHandle(token));
    wchar_t exe[MAX_PATH];
    DWORD n = GetModuleFileNameW(NULL, exe, MAX_PATH);
    REQUIRE(n > 0 && n < MAX_PATH);
    SECURITY_ATTRIBUTES sa = {sizeof(sa), NULL, TRUE};
    HANDLE map = CreateFileMappingW(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, 0, sizeof(*gate), NULL);
    CHECK(map);
    gate = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, sizeof(*gate));
    CHECK(gate);
    HANDLE payload = open_file(L"payload", CREATE_NEW);
    HANDLE next = open_file(L"life", CREATE_NEW);
    wchar_t fs[MAX_PATH];
    CHECK(GetVolumeInformationByHandleW(payload, NULL, 0, NULL, NULL, NULL, fs, MAX_PATH));
    REQUIRE(!wcscmp(fs, L"NTFS"));
    CHECK(DeviceIoControl(payload, FSCTL_SET_SPARSE, NULL, 0, NULL, 0, &bytes, NULL));
    memset(first, 0, TOTAL);
    memset(after, 0, TOTAL);
    printf("x64 elevated=0 fs=NTFS sparse=1 threads=%d slot=%d\n", THREADS, SLOT);
    for (int control = 1; control >= 0; --control) {
        int lock_before_signal = 0;
        for (iteration = 1; iteration <= 200; ++iteration) {
            lock_before_signal += trial(exe, map, next, payload, control);
            if (iteration % 25 == 0) {
                printf("%s iterations=%d changed=%d lock_before_signal=%d\n",
                       control ? "control" : "killed", iteration, control ? iteration : 0, lock_before_signal);
                fflush(stdout);
            }
        }
    }
    CHECK(CloseHandle(next));
    CHECK(CloseHandle(payload));
    CHECK(DeleteFileW(L"life"));
    CHECK(DeleteFileW(L"payload"));
    return 0;
}
