// Included ahead of every C file of dav2d and SVT-AV2 in the iOS builds (see
// build-dav2d.sh and build-svtav2.sh). Their worker threads tell iOS nothing about how
// urgent they are, and do not take it over from the thread that starts them, so iOS
// runs them at its default class.
//
// When the app sets the variable CODEC_THREADS_ENV before a call, each new worker thread
// gives itself the class CODEC_THREADS_CLASS. Without it, this is plain pthread_create.
#if !defined(IOS_CODEC_THREADS_H) && !defined(__ASSEMBLER__) // Meson passes C flags to assembly too
#define IOS_CODEC_THREADS_H

#include <errno.h>
#include <pthread.h>
#include <pthread/qos.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct codec_thread_start {
    void *(*run)(void *);
    void *arg;
};

static inline void *codec_thread_main(void *start) {
    const struct codec_thread_start thread = *(struct codec_thread_start *)start;
    free(start);
    const int error = pthread_set_qos_class_self_np(CODEC_THREADS_CLASS, CODEC_THREADS_RELATIVE);
    if (error) {
        fprintf(stderr, "[av2call] %s thread stays at the default urgency: %s\n", CODEC_THREADS_NAME, strerror(error));
    } else {
        fprintf(stderr, "[av2call] %s thread is urgent: class 0x%x, relative %d\n", CODEC_THREADS_NAME,
                CODEC_THREADS_CLASS, CODEC_THREADS_RELATIVE);
    }
    return thread.run(thread.arg);
}

static inline int codec_thread_create(pthread_t *thread, const pthread_attr_t *attr, void *(*run)(void *), void *arg) {
    if (!getenv(CODEC_THREADS_ENV)) return pthread_create(thread, attr, run, arg);
    struct codec_thread_start *start = (struct codec_thread_start *)malloc(sizeof(*start));
    if (!start) return EAGAIN;
    start->run = run;
    start->arg = arg;
    const int error = pthread_create(thread, attr, codec_thread_main, start);
    if (error) free(start);
    return error;
}

#define pthread_create codec_thread_create

#endif
