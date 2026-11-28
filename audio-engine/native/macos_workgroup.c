// Apple Silicon / macOS CoreAudio Audio Workgroups (`os_workgroup_t`),
// real-time Mach thread time-constraint scheduling, and lock-free Mach semaphores.

#include <CoreAudio/CoreAudio.h>
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/semaphore.h>
#include <mach/thread_policy.h>
#include <os/workgroup.h>
#include <pthread.h>
#include <pthread/qos.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static AudioDeviceID find_output_device_id(const char *target_name) {
    if (target_name != NULL && target_name[0] != '\0') {
        AudioObjectPropertyAddress list_addr = {
            kAudioHardwarePropertyDevices,
            kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyElementMain
        };
        UInt32 data_size = 0;
        if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &list_addr, 0, NULL, &data_size) == noErr &&
            data_size >= sizeof(AudioDeviceID)) {
            UInt32 count = data_size / sizeof(AudioDeviceID);
            AudioDeviceID *devices = (AudioDeviceID *)malloc(data_size);
            if (devices != NULL) {
                if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &list_addr, 0, NULL, &data_size, devices) == noErr) {
                    AudioObjectPropertyAddress name_addr = {
                        kAudioObjectPropertyName,
                        kAudioObjectPropertyScopeGlobal,
                        kAudioObjectPropertyElementMain
                    };
                    for (UInt32 i = 0; i < count; i++) {
                        CFStringRef cf_name = NULL;
                        UInt32 name_size = sizeof(CFStringRef);
                        if (AudioObjectGetPropertyData(devices[i], &name_addr, 0, NULL, &name_size, &cf_name) == noErr &&
                            cf_name != NULL) {
                            char buf[512];
                            Boolean ok = CFStringGetCString(cf_name, buf, sizeof(buf), kCFStringEncodingUTF8);
                            CFRelease(cf_name);
                            if (ok && strcmp(buf, target_name) == 0) {
                                AudioDeviceID found = devices[i];
                                free(devices);
                                return found;
                            }
                        }
                    }
                }
                free(devices);
            }
        }
    }

    AudioObjectPropertyAddress default_addr = {
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    AudioDeviceID default_id = kAudioObjectUnknown;
    UInt32 size = sizeof(AudioDeviceID);
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &default_addr, 0, NULL, &size, &default_id) == noErr) {
        return default_id;
    }
    return kAudioObjectUnknown;
}

/// Query the CoreAudio I/O thread `os_workgroup_t` for the active output device (macOS 11+).
/// Returns a retained `os_workgroup_t` cast to `void*`, or NULL if unavailable.
void *mashedup_get_audio_workgroup(const char *device_name) {
    AudioDeviceID dev_id = find_output_device_id(device_name);
    if (dev_id == kAudioObjectUnknown) {
        return NULL;
    }

    AudioObjectPropertyAddress wg_addr = {
        kAudioDevicePropertyIOThreadOSWorkgroup,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    if (!AudioObjectHasProperty(dev_id, &wg_addr)) {
        return NULL;
    }

    os_workgroup_t wg = NULL;
    UInt32 size = sizeof(os_workgroup_t);
    OSStatus status = AudioObjectGetPropertyData(dev_id, &wg_addr, 0, NULL, &size, &wg);
    if (status != noErr || wg == NULL) {
        return NULL;
    }
    return (void *)wg;
}

void *mashedup_workgroup_retain(void *wg) {
    if (wg == NULL) {
        return NULL;
    }
    return (void *)os_retain((os_workgroup_t)wg);
}

void mashedup_workgroup_release(void *wg) {
    if (wg != NULL) {
        os_release((os_workgroup_t)wg);
    }
}

/// Join the calling worker thread to CoreAudio's real-time Audio Workgroup.
/// `token_buf` must point to at least 64 bytes of aligned storage.
int32_t mashedup_workgroup_join(void *wg, void *token_buf) {
    if (wg == NULL || token_buf == NULL) {
        return -1;
    }
    return (int32_t)os_workgroup_join((os_workgroup_t)wg, (os_workgroup_join_token_t)token_buf);
}

void mashedup_workgroup_leave(void *wg, void *token_buf) {
    if (wg != NULL && token_buf != NULL) {
        os_workgroup_leave((os_workgroup_t)wg, (os_workgroup_join_token_t)token_buf);
    }
}

/// Promote the calling audio worker thread to real-time Mach time-constraint policy
/// so Apple Silicon schedules it on Performance cores alongside CoreAudio.
void mashedup_set_realtime_thread(uint32_t sample_rate, uint32_t buffer_frames) {
    pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);

    if (sample_rate < 8000) sample_rate = 44100;
    if (buffer_frames < 32) buffer_frames = 512;

    mach_timebase_info_data_t tb;
    if (mach_timebase_info(&tb) != KERN_SUCCESS || tb.numer == 0) {
        return;
    }

    double period_ns = ((double)buffer_frames / (double)sample_rate) * 1e9;
    double ticks_per_ns = (double)tb.denom / (double)tb.numer;
    uint32_t period_ticks = (uint32_t)(period_ns * ticks_per_ns);
    if (period_ticks < 1000) period_ticks = 1000;

    thread_time_constraint_policy_data_t policy;
    policy.period = period_ticks;
    policy.computation = (uint32_t)(period_ticks * 0.45);
    policy.constraint = (uint32_t)(period_ticks * 0.85);
    policy.preemptible = 1;

    thread_policy_set(
        mach_thread_self(),
        THREAD_TIME_CONSTRAINT_POLICY,
        (thread_policy_t)&policy,
        THREAD_TIME_CONSTRAINT_POLICY_COUNT
    );
}

/// Create a zero-allocation, real-time-safe Mach semaphore.
uint32_t mashedup_sem_create(void) {
    semaphore_t sem = MACH_PORT_NULL;
    kern_return_t kr = semaphore_create(mach_task_self(), &sem, SYNC_POLICY_FIFO, 0);
    if (kr != KERN_SUCCESS) {
        return 0;
    }
    return (uint32_t)sem;
}

/// Real-time-safe wakeup from CoreAudio callback (non-blocking Mach trap, zero locks).
void mashedup_sem_signal(uint32_t sem) {
    if (sem != 0) {
        semaphore_signal((semaphore_t)sem);
    }
}

/// Sleep worker thread until signaled (0% CPU while idle).
void mashedup_sem_wait(uint32_t sem) {
    if (sem != 0) {
        while (semaphore_wait((semaphore_t)sem) == KERN_ABORTED) {
            // Retry on signal interrupt
        }
    }
}

void mashedup_sem_destroy(uint32_t sem) {
    if (sem != 0) {
        semaphore_destroy(mach_task_self(), (semaphore_t)sem);
    }
}
