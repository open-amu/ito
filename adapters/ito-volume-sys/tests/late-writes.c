// Check the bytes visible at flock handoff, before waitpid can hide late writes.
// Run in a private directory on the filesystem under test, under an outer timeout.
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

enum { THREADS = 8, SLOT = 1 << 20, SIZE = THREADS * SLOT };
static unsigned char buffers[THREADS][SLOT];
static unsigned char snapshot[SIZE];
static pid_t child;

static _Noreturn void fail(const char *what, int error) {
    if (child > 0) {
        if (kill(child, SIGKILL) < 0 && errno != ESRCH)
            perror("kill during cleanup");
        pid_t result;
        do {
            result = waitpid(child, NULL, 0);
        } while (result < 0 && errno == EINTR);
        if (result < 0)
            perror("waitpid during cleanup");
    }
    fprintf(stderr, "%s%s%s\n", what, error ? ": " : "", error ? strerror(error) : "");
    _exit(EXIT_FAILURE);
}

#define CHECK(call) do { if ((call) < 0) fail(#call, errno); } while (0)

static void notify(int gate, char marker) {
    ssize_t n = send(gate, &marker, 1, MSG_NOSIGNAL);
    if (n != 1)
        fail("send marker", n < 0 ? errno : 0);
}

static void expect(int gate, char expected) {
    char marker;
    ssize_t n = recv(gate, &marker, 1, 0);
    if (n != 1 || marker != expected)
        fail("missing or unexpected marker", n < 0 ? errno : 0);
}

struct writer {
    int slot, payload, lock, gate;
    bool control;
};

static void *write_slot(void *arg) {
    const struct writer *w = arg;
    unsigned char *data = buffers[w->slot];
    for (unsigned turn = 1; ; ++turn) {
        memset(data, (unsigned char)turn, SLOT);
        ssize_t n = pwrite(w->payload, data, SLOT, w->slot * SLOT);
        if (n != SLOT)
            fail("incomplete slot write", n < 0 ? errno : 0);
        if (turn == 1 || turn % 16 == 0 || w->control)
            CHECK(fsync(w->payload));
        if (turn == 1)
            notify(w->gate, 'R');
        if (!w->control)
            continue;
        // Only slot zero can change in the control. Wait for the contender
        // to capture the first write before starting the second.
        if (w->slot == 0 && turn == 1) {
            expect(w->gate, 'C');
            CHECK(close(w->lock));
            notify(w->gate, 'L');
            expect(w->gate, 'W');
            continue;
        }
        if (turn == 2)
            notify(w->gate, 'D');
        return NULL;
    }
}

static _Noreturn void owner(pid_t parent, int payload, int lock, int gate, bool control) {
    // Also cover the parent being killed by the enclosing test timeout.
    CHECK(prctl(PR_SET_PDEATHSIG, SIGKILL));
    if (getppid() != parent)
        fail("lost supervisor", 0);
    CHECK(flock(lock, LOCK_EX));
    struct writer jobs[THREADS];
    for (int i = 0; i < THREADS; ++i) {
        jobs[i] = (struct writer){i, payload, lock, gate, control};
        pthread_t thread;
        int err = pthread_create(&thread, NULL, write_slot, &jobs[i]);
        if (!err)
            err = pthread_detach(thread);
        if (err)
            fail("start writer", err);
    }
    // Keep the lock and every writer's arguments alive until the actual kill.
    for (;;)
        pause();
}

static bool trial(int payload, const unsigned char *shared, bool control) {
    // Open two independent file descriptions before removing the private name.
    char name[] = "life.XXXXXX";
    int held = mkstemp(name);
    CHECK(held);
    int next = open(name, O_RDWR);
    int err = errno;
    CHECK(unlink(name));
    if (next < 0)
        fail("open contender", err);
    int gate[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, gate));
    pid_t parent = getpid();
    child = fork();
    CHECK(child);
    if (!child) {
        CHECK(close(gate[0]));
        CHECK(close(next));
        owner(parent, payload, held, gate[1], control);
    }
    CHECK(close(gate[1]));
    CHECK(close(held));
    for (int i = 0; i < THREADS; ++i)
        expect(gate[0], 'R');
    if (flock(next, LOCK_EX | LOCK_NB) == 0 || errno != EWOULDBLOCK)
        fail("expected lock contention", 0);
    if (control) {
        notify(gate[0], 'C');
        expect(gate[0], 'L');
    } else {
        CHECK(kill(child, SIGKILL));
    }
    CHECK(flock(next, LOCK_EX));
    memcpy(snapshot, shared, SIZE);
    if (control) {
        notify(gate[0], 'W');
        expect(gate[0], 'D');
        CHECK(kill(child, SIGKILL));
    }
    int status;
    CHECK(waitpid(child, &status, 0));
    child = 0;
    if (!WIFSIGNALED(status) || WTERMSIG(status) != SIGKILL)
        fail("owner did not die by SIGKILL", 0);
    bool changed = memcmp(snapshot, shared, SIZE) != 0;
    CHECK(close(gate[0]));
    CHECK(close(next));
    return changed;
}

int main(int argc, char **argv) {
    bool control = argc == 3 && strcmp(argv[2], "control") == 0;
    if (argc != 2 && !control)
        fail("usage: late-writes ITERATIONS [control]", 0);
    char *end;
    errno = 0;
    long count = strtol(argv[1], &end, 10);
    if (errno || *end || count < 1 || count > INT_MAX)
        fail("invalid iteration count", 0);

    char name[] = "payload.XXXXXX";
    int payload = mkstemp(name);
    CHECK(payload);
    CHECK(unlink(name));
    CHECK(ftruncate(payload, SIZE));
    void *shared = mmap(NULL, SIZE, PROT_READ, MAP_SHARED, payload, 0);
    if (shared == MAP_FAILED)
        fail("map payload", errno);
    int changed = 0;
    for (long i = 0; i < count; ++i)
        changed += trial(payload, shared, control);
    CHECK(munmap(shared, SIZE));
    CHECK(close(payload));
    printf("%s iterations=%ld writes_after_lock=%d\n", control ? "control" : "flock", count, changed);
    CHECK(fflush(stdout));
    return changed == (control ? count : 0) ? EXIT_SUCCESS : EXIT_FAILURE;
}
