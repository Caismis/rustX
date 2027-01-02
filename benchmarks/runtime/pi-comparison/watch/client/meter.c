// Link only into the benchmark executable. Use the SQLite bundled by rusqlite.
#define _GNU_SOURCE
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <sys/uio.h>
#include <unistd.h>

typedef struct sqlite3 sqlite3;
typedef struct sqlite3_stmt sqlite3_stmt;
extern int __real_sqlite3_open_v2(const char *, sqlite3 **, int, const char *);
extern int sqlite3_trace_v2(sqlite3 *, unsigned,
                           int (*)(unsigned, void *, void *, void *), void *);
extern const char *sqlite3_sql(sqlite3_stmt *);
extern const char *sqlite3_db_filename(sqlite3 *, const char *);

// The Execution Client inherits XDG_DATA_HOME but clears custom variables.
static int fd = -1;

__attribute__((constructor)) static void open_meter(void) {
    const char *home = getenv("XDG_DATA_HOME");
    if (!home) return;
    char path[PATH_MAX];
    int n = snprintf(path, sizeof path, "%s/.rustx-bench-sql", home);
    if (n > 0 && (size_t)n < sizeof path)
        fd = open(path, O_WRONLY | O_APPEND | O_CLOEXEC | O_NOFOLLOW);
}

extern int sqlite3_stmt_status(sqlite3_stmt *, int, int);
extern int sqlite3_column_count(sqlite3_stmt *);
extern int sqlite3_column_type(sqlite3_stmt *, int);
extern int sqlite3_column_bytes(sqlite3_stmt *, int);

enum { STMT = 1, PROFILE = 2, ROW = 4 };
enum { FULLSCAN = 1, SORT = 2, VM_STEP = 4 };
enum { INTEGER = 1, FLOAT = 2, TEXT = 3, BLOB = 4 };

typedef struct Execution {
    sqlite3_stmt *stmt;
    struct Execution *next;
    unsigned vm, sort, fullscan, trigger_traces;
    unsigned long long rows, bytes;
} Execution;

static Execution *active;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;

static void record_execution(sqlite3 *db, Execution *e) {
    sqlite3_stmt *stmt = e->stmt;
    const char *sql = sqlite3_sql(stmt);
    const char *file = sqlite3_db_filename(db, "main");
    if (!file || !*file) file = ":temporary:";
    char pid[32], work[160], thread[16];
    if (pthread_getname_np(pthread_self(), thread, sizeof thread)) abort();
    int n = snprintf(work, sizeof work, "%u %u %u %llu %llu %u",
                     sqlite3_stmt_status(stmt, VM_STEP, 0) - e->vm,
                     sqlite3_stmt_status(stmt, SORT, 0) - e->sort,
                     sqlite3_stmt_status(stmt, FULLSCAN, 0) - e->fullscan,
                     e->rows, e->bytes, e->trigger_traces);
    if (n < 0 || (size_t)n >= sizeof work) abort();
    snprintf(pid, sizeof pid, "%ld", (long)getpid());
    struct iovec record[] = {
        {pid, strlen(pid) + 1},
        {(void *)file, strlen(file) + 1},
        {(void *)sql, strlen(sql) + 1},
        {work, (size_t)n + 1},
        {thread, strlen(thread) + 1},
    };
    // A single O_APPEND write keeps records intact across threads and processes.
    const int fields = sizeof record / sizeof record[0];
    ssize_t size = 0;
    for (int i = 0; i < fields; i++) size += record[i].iov_len;
    if (writev(fd, record, fields) != size) abort();
}

static int statement(unsigned event, void *db, void *ptr, void *trace) {
    sqlite3_stmt *stmt = ptr;
    // Multiple cursors can overlap even on one connection. PROFILE fires on
    // completion, reset or finalize, including cursors abandoned after one row.
    pthread_mutex_lock(&lock);
    Execution **slot = &active;
    while (*slot && (*slot)->stmt != stmt) slot = &(*slot)->next;
    Execution *e = *slot;
    if (event == STMT && !e) {
        const char *sql = sqlite3_sql(stmt);
        if (sql && (strncmp(trace, "--", 2) || !strcmp(trace, sql))) {
            e = calloc(1, sizeof *e);
            if (!e) abort();
            *slot = e;
            e->stmt = stmt;
            e->vm = sqlite3_stmt_status(stmt, VM_STEP, 0);
            e->sort = sqlite3_stmt_status(stmt, SORT, 0);
            e->fullscan = sqlite3_stmt_status(stmt, FULLSCAN, 0);
        }
    } else if (event == PROFILE && e) {
        *slot = e->next;
    }
    pthread_mutex_unlock(&lock);
    if (!e) return 0;
    if (event == ROW) {
        e->rows++;
        for (int i = 0; i < sqlite3_column_count(stmt); i++) {
            switch (sqlite3_column_type(stmt, i)) {
                case INTEGER: case FLOAT: e->bytes += 8; break;
                case TEXT: case BLOB: e->bytes += sqlite3_column_bytes(stmt, i); break;
            }
        }
    } else if (event == PROFILE) {
        record_execution(db, e);
        free(e);
    } else if (!strncmp(trace, "--", 2) && strcmp(trace, sqlite3_sql(stmt))) {
        e->trigger_traces++;
    }
    return 0;
}

int __wrap_sqlite3_open_v2(const char *name, sqlite3 **db, int flags, const char *vfs) {
    int rc = __real_sqlite3_open_v2(name, db, flags, vfs);
    if (!rc && fd >= 0 && sqlite3_trace_v2(*db, STMT | PROFILE | ROW, statement, *db)) abort();
    return rc;
}
