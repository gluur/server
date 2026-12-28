/* A driver `/dev/mpp_service` and memory heaps that do not exist, for the test on an ordinary computer. It gives back a stream that is no
 * picture, but shows what the encoder was told.
 *
 * SPDX-License-Identifier: BSD-3-Clause
 * Copyright (c) 2026, The Gluur authors
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#define SERVICE _IOW('v', 1, unsigned int)
#define ENCODER 16
#define REGISTERS 6144

struct request {
    uint32_t cmd, flag, size, offset;
    uint64_t data;
};

/* Mirrored in tests/simulated.rs. */
struct seen {
    int32_t opened_late, unknown_requests, pictures, errors, nal, width, height, first_byte, broken, bad_file;
};

static struct seen seen;
static int locked;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static uint32_t registers[REGISTERS];
static struct request reads[16];
static int read_count;
#define POOL 64
#define PIECE (16 << 20)
static int pool[POOL], pool_count, pool_next;

void simulated_look(struct seen *out)
{
    pthread_mutex_lock(&lock);
    *out = seen;
    pthread_mutex_unlock(&lock);
}

/* From now on every opened file counts. */
void simulated_lock(void)
{
    locked = 1;
}

/* The next pictures fail. */
void simulated_break(int on)
{
    seen.broken = on;
}

static int known(const char *path)
{
    return !strcmp(path, "/dev/mpp_service") || !strcmp(path, "/dev/dma_heap") || !strncmp(path, "/dev/dma_heap/system", 20);
}

int simulated_access(const char *path, int mode)
{
    (void)mode;
    if (known(path))
        return 0;
    errno = ENOENT;
    return -1;
}

int simulated_open(const char *path, int flags, ...)
{
    static const char compatible[] = "glinet,rm1-poe\0rockchip,rv1126b";

    (void)flags;
    if (locked) {
        fprintf(stderr, "opened late: %s\n", path);
        seen.opened_late++;
    }
    if (!strcmp(path, "/proc/device-tree/compatible")) {
        int fd = memfd_create("compatible", MFD_CLOEXEC);
        if (write(fd, compatible, sizeof(compatible)) != sizeof(compatible))
            return -1;
        lseek(fd, 0, SEEK_SET);
        return fd;
    }
    if (known(path)) {
        /* All the memory at once: a role without rights cannot make more. It takes room only where somebody writes. */
        while (pool_count < POOL) {
            int memory = memfd_create("memory", MFD_CLOEXEC);
            if (memory < 0 || ftruncate(memory, PIECE))
                return -1;
            pool[pool_count++] = memory;
        }
        return open("/dev/null", O_RDWR | O_CLOEXEC);
    }
    errno = ENOENT;
    return -1;
}

FILE *simulated_fopen(const char *path, const char *mode)
{
    (void)mode;
    if (locked) {
        fprintf(stderr, "opened late: %s\n", path);
        seen.opened_late++;
    }
    errno = ENOENT;
    return NULL;
}

/* The other names of the same functions in glibc. */
FILE *simulated_fopen64(const char *path, const char *mode) __attribute__((alias("simulated_fopen")));

/* "Encodes": one unit of a stream, with the first byte of the picture in it. */
static void encode(const struct request *offsets)
{
    /* Register 174 is where the stream begins, 160 where the picture is. Both hold the number of a file, and the driver adds an offset. */
    int to = (int)registers[174], from = (int)registers[160];
    uint32_t at = 0;
    unsigned char first = 0;

    if (offsets) {
        const uint32_t *o = (const uint32_t *)(uintptr_t)offsets->data;
        for (uint32_t i = 0; i < offsets->size / 8; i++)
            if (o[2 * i] == 174)
                at = o[2 * i + 1];
    }
    if (pread(from, &first, 1, 0) != 1)
        seen.bad_file++;
    seen.first_byte = first;
    seen.nal = registers[236] >> 2 & 31;
    seen.pictures++;
    unsigned char unit[64] = {0, 0, 0, 1, (unsigned char)((registers[236] & 3) << 5 | seen.nal), first | 1};
    memset(unit + 6, 0x55, sizeof(unit) - 6);
    char *memory = mmap(NULL, at + sizeof(unit), PROT_READ | PROT_WRITE, MAP_SHARED, to, 0);
    if (memory == MAP_FAILED) {
        seen.bad_file++;
    } else {
        memcpy(memory + at, unit, sizeof(unit));
        munmap(memory, at + sizeof(unit));
    }
    /* What it did, and how many bytes. */
    registers[11] = seen.broken ? 1 << 8 : 1;
    registers[4096] = sizeof(unit);
}

static int request(const struct request *r)
{
    const struct request *offsets = NULL;
    int work = 0;

    for (;; r++) {
        void *data = (void *)(uintptr_t)r->data;
        switch (r->cmd) {
        case 0x000:
            *(uint32_t *)data = 1u << ENCODER;
            break;
        case 0x001:
            *(uint32_t *)data = 0x50603312;
            break;
        case 0x100:
            if (*(uint32_t *)data != ENCODER)
                return errno = EINVAL, -1;
            break;
        case 0x200:
            if (r->offset + r->size > sizeof(registers))
                return errno = EINVAL, -1;
            memcpy((char *)registers + r->offset, data, r->size);
            work = 1;
            break;
        case 0x201:
            if (r->offset + r->size > sizeof(registers) || read_count == 16)
                return errno = EINVAL, -1;
            reads[read_count++] = *r;
            break;
        case 0x202:
            offsets = r;
            break;
        case 0x203:
        case 0x400:
        case 0x402:
        case 0x403:
            break;
        case 0x401:
            *(uint32_t *)data = 0x1000;
            break;
        case 0x300:
            for (int i = 0; i < read_count; i++)
                memcpy((void *)(uintptr_t)reads[i].data, (char *)registers + reads[i].offset, reads[i].size);
            read_count = 0;
            break;
        default:
            fprintf(stderr, "unknown command %x\n", r->cmd);
            seen.errors++;
            return errno = EINVAL, -1;
        }
        if (!(r->flag & 1) || r->flag & 2)
            break;
    }
    if (work)
        encode(offsets);
    return 0;
}

int simulated_ioctl(int fd, unsigned long number, ...)
{
    va_list all;
    void *data;
    int ret = 0;

    va_start(all, number);
    data = va_arg(all, void *);
    va_end(all);
    (void)fd;
    pthread_mutex_lock(&lock);
    switch ((uint32_t)number) {
    case (uint32_t)SERVICE:
        ret = request(data);
        break;
    case 0xc0184800: {
        struct { uint64_t length; uint32_t fd, flags; uint64_t heap; } *a = data;
        int memory = pool_next < pool_count && a->length <= PIECE ? pool[pool_next++] : memfd_create("memory", MFD_CLOEXEC);
        if (memory < 0 || ((a->length > PIECE || pool_next == pool_count) && ftruncate(memory, (off_t)a->length)))
            ret = -1;
        a->fd = (uint32_t)memory;
        break;
    }
    case 0x40086200:
    case 0x40106202:
        break;
    default:
        fprintf(stderr, "unknown request %lx\n", number);
        seen.unknown_requests++;
        errno = ENOTTY;
        ret = -1;
    }
    pthread_mutex_unlock(&lock);
    return ret;
}
