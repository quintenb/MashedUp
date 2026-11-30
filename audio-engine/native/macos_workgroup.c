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

typedef struct {
    char name[256];
    uint32_t channels;
    uint32_t sample_rate;
    uint8_t is_default;
    uint8_t _pad[3];
} MashedupCoreAudioDeviceInfo;

static int get_device_name_utf8(AudioDeviceID dev_id, char *out_buf, size_t out_len) {
    if (out_buf == NULL || out_len == 0) {
        return 0;
    }
    out_buf[0] = '\0';

    // Match cpal's exact device name lookup first (`kAudioDevicePropertyDeviceNameCFString` on Output scope),
    // then fall back to `kAudioObjectPropertyName` on Global scope.
    AudioObjectPropertyAddress addrs[2] = {
        {
            kAudioDevicePropertyDeviceNameCFString,
            kAudioDevicePropertyScopeOutput,
            kAudioObjectPropertyElementMain
        },
        {
            kAudioObjectPropertyName,
            kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyElementMain
        }
    };

    for (int i = 0; i < 2; i++) {
        CFStringRef cf_name = NULL;
        UInt32 name_size = sizeof(CFStringRef);
        if (AudioObjectGetPropertyData(dev_id, &addrs[i], 0, NULL, &name_size, &cf_name) == noErr &&
            cf_name != NULL) {
            Boolean ok = CFStringGetCString(cf_name, out_buf, (CFIndex)out_len, kCFStringEncodingUTF8);
            CFRelease(cf_name);
            if (ok && out_buf[0] != '\0') {
                return 1;
            }
        }
    }
    return 0;
}

static uint32_t get_device_output_channels_and_rate(AudioDeviceID dev_id, uint32_t *out_sample_rate) {
    // Check device is alive if property exists
    AudioObjectPropertyAddress alive_addr = {
        kAudioDevicePropertyDeviceIsAlive,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    if (AudioObjectHasProperty(dev_id, &alive_addr)) {
        UInt32 alive = 1;
        UInt32 alive_size = sizeof(alive);
        if (AudioObjectGetPropertyData(dev_id, &alive_addr, 0, NULL, &alive_size, &alive) == noErr && alive == 0) {
            return 0;
        }
    }

    // Verify the device actually exposes at least 1 output stream channel
    AudioObjectPropertyAddress cfg_addr = {
        kAudioDevicePropertyStreamConfiguration,
        kAudioObjectPropertyScopeOutput,
        kAudioObjectPropertyElementMain
    };
    UInt32 cfg_size = 0;
    if (AudioObjectGetPropertyDataSize(dev_id, &cfg_addr, 0, NULL, &cfg_size) != noErr ||
        cfg_size < sizeof(AudioBufferList)) {
        return 0;
    }
    AudioBufferList *abl = (AudioBufferList *)malloc(cfg_size);
    if (abl == NULL) {
        return 0;
    }
    uint32_t total_out_channels = 0;
    if (AudioObjectGetPropertyData(dev_id, &cfg_addr, 0, NULL, &cfg_size, abl) == noErr) {
        for (UInt32 b = 0; b < abl->mNumberBuffers; b++) {
            total_out_channels += abl->mBuffers[b].mNumberChannels;
        }
    }
    free(abl);
    if (total_out_channels == 0) {
        return 0;
    }

    // Read current output ASBD (same pure read-only HAL property cpal uses for default_output_config,
    // without instantiating an AUHAL AudioUnit or mutating CoreAudio stream usage!).
    AudioObjectPropertyAddress fmt_addr = {
        kAudioDevicePropertyStreamFormat,
        kAudioObjectPropertyScopeOutput,
        kAudioObjectPropertyElementMain
    };
    AudioStreamBasicDescription asbd;
    memset(&asbd, 0, sizeof(asbd));
    UInt32 fmt_size = sizeof(asbd);
    if (AudioObjectGetPropertyData(dev_id, &fmt_addr, 0, NULL, &fmt_size, &asbd) != noErr) {
        return 0;
    }
    if (asbd.mFormatID != kAudioFormatLinearPCM || asbd.mChannelsPerFrame == 0) {
        return 0;
    }

    uint32_t sr = (uint32_t)asbd.mSampleRate;
    if (sr == 0) {
        AudioObjectPropertyAddress sr_addr = {
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyElementMain
        };
        Float64 nom_sr = 0.0;
        UInt32 sr_size = sizeof(nom_sr);
        if (AudioObjectGetPropertyData(dev_id, &sr_addr, 0, NULL, &sr_size, &nom_sr) == noErr && nom_sr > 0.0) {
            sr = (uint32_t)nom_sr;
        }
    }
    if (sr == 0) {
        return 0;
    }

    if (out_sample_rate != NULL) {
        *out_sample_rate = sr;
    }
    return (uint32_t)asbd.mChannelsPerFrame;
}

/// Pure read-only CoreAudio HAL enumeration of active output devices.
/// Unlike `cpal::Host::output_devices()` / `Device::default_output_config()`, this NEVER instantiates
/// an AUHAL `AudioUnit` or triggers `HALC_ProxyIOContext::_TellServerAboutStreamUsage`, so polling it
/// causes ZERO contention on `coreaudiod` / `usbaudiod` (critical for shared USB DJ interfaces like DDJ-FLX10).
uint32_t mashedup_list_output_devices(MashedupCoreAudioDeviceInfo *out_devices, uint32_t max_devices) {
    if (out_devices == NULL || max_devices == 0) {
        return 0;
    }

    AudioObjectPropertyAddress default_addr = {
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    AudioDeviceID default_id = kAudioObjectUnknown;
    UInt32 def_size = sizeof(AudioDeviceID);
    AudioObjectGetPropertyData(kAudioObjectSystemObject, &default_addr, 0, NULL, &def_size, &default_id);

    AudioObjectPropertyAddress list_addr = {
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    UInt32 data_size = 0;
    if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &list_addr, 0, NULL, &data_size) != noErr ||
        data_size < sizeof(AudioDeviceID)) {
        return 0;
    }

    UInt32 count = data_size / sizeof(AudioDeviceID);
    AudioDeviceID *devices = (AudioDeviceID *)malloc(data_size);
    if (devices == NULL) {
        return 0;
    }

    uint32_t written = 0;
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &list_addr, 0, NULL, &data_size, devices) == noErr) {
        for (UInt32 i = 0; i < count && written < max_devices; i++) {
            uint32_t sr = 0;
            uint32_t ch = get_device_output_channels_and_rate(devices[i], &sr);
            if (ch == 0 || sr == 0) {
                continue;
            }
            MashedupCoreAudioDeviceInfo *slot = &out_devices[written];
            memset(slot, 0, sizeof(*slot));
            if (!get_device_name_utf8(devices[i], slot->name, sizeof(slot->name))) {
                continue;
            }
            slot->channels = ch;
            slot->sample_rate = sr;
            slot->is_default = (devices[i] == default_id) ? 1 : 0;
            written++;
        }
    }

    free(devices);
    return written;
}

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
                    for (UInt32 i = 0; i < count; i++) {
                        uint32_t sr = 0;
                        if (get_device_output_channels_and_rate(devices[i], &sr) == 0) {
                            continue;
                        }
                        char buf[512];
                        if (get_device_name_utf8(devices[i], buf, sizeof(buf)) && strcmp(buf, target_name) == 0) {
                            AudioDeviceID found = devices[i];
                            free(devices);
                            return found;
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

/// Pure read-only query of the output device's current CoreAudio hardware IO buffer frame size.
/// Returns 0 if unavailable.
uint32_t mashedup_get_device_buffer_frame_size(const char *device_name) {
    AudioDeviceID dev_id = find_output_device_id(device_name);
    if (dev_id == kAudioObjectUnknown) {
        return 0;
    }
    AudioObjectPropertyAddress addr = {
        kAudioDevicePropertyBufferFrameSize,
        kAudioObjectPropertyScopeOutput,
        kAudioObjectPropertyElementMain
    };
    UInt32 frames = 0;
    UInt32 size = sizeof(frames);
    if (AudioObjectGetPropertyData(dev_id, &addr, 0, NULL, &size, &frames) == noErr && frames > 0) {
        return (uint32_t)frames;
    }
    return 0;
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
/// Uses `period = 0` (non-periodic semaphore-driven helper) and caps the scheduling budget
/// at 256 frames so workers still meet deadlines even if a co-running DJ app (e.g. djay Pro)
/// lowers the shared USB interface's hardware buffer size!
void mashedup_set_realtime_thread(uint32_t sample_rate, uint32_t buffer_frames) {
    pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);

    if (sample_rate < 8000) sample_rate = 44100;
    if (buffer_frames < 32) buffer_frames = 128;
    uint32_t budget_frames = buffer_frames > 256 ? 256 : buffer_frames;

    mach_timebase_info_data_t tb;
    if (mach_timebase_info(&tb) != KERN_SUCCESS || tb.numer == 0) {
        return;
    }

    double budget_ns = ((double)budget_frames / (double)sample_rate) * 1e9;
    double ticks_per_ns = (double)tb.denom / (double)tb.numer;
    uint32_t budget_ticks = (uint32_t)(budget_ns * ticks_per_ns);
    if (budget_ticks < 1000) budget_ticks = 1000;

    thread_time_constraint_policy_data_t policy;
    policy.period = 0;
    policy.computation = (uint32_t)(budget_ticks * 0.45);
    policy.constraint = (uint32_t)(budget_ticks * 0.85);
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
