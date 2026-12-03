// Native macOS Audio Unit (AUv2 + AUv3) real-time host + shared floating NSWindow helper
// for both Audio Unit and VST3 plugin editors.
//
// Real-time safety invariants:
// - `mashedup_au_process` NEVER invokes Objective-C messaging, NEVER allocates memory, and NEVER
//   acquires mutexes: it calls the pre-captured `AURenderBlock` and `AUScheduleMIDIEventBlock`
//   with stack-allocated `AudioBufferList`s and pre-captured `AURenderPullInputBlock`.
// - Plugin UI windows (`NSWindow`) are always created/manipulated on the macOS main thread.

#import <AppKit/AppKit.h>
#import <AVFAudio/AVFAudio.h>
#import <AudioToolbox/AudioToolbox.h>
#import <CoreAudioKit/CoreAudioKit.h>
#import <Foundation/Foundation.h>
#import <Security/Security.h>
#include <dlfcn.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint32_t au_type;
    uint32_t au_subtype;
    uint32_t au_manufacturer;
    uint8_t is_instrument; // 0 = Effect, 1 = Instrument
    uint8_t has_custom_ui;
    uint8_t _pad[2];
    char name[128];
    char manufacturer[128];
    char version[32];
} MashedupAuDescriptor;

typedef struct {
    double sample_rate;
    double bpm;
    double beat_position;
    double bar_position;
    int64_t sample_time;
    uint8_t playing;
    uint8_t _pad[7];
} MashedupPluginTransport;

typedef struct {
    uint32_t sample_offset;
    uint8_t status;
    uint8_t data1;
    uint8_t data2;
    uint8_t _pad;
} MashedupMidiEvent;

typedef struct {
    uint64_t address;
    float min_value;
    float max_value;
    float value;
    char name[128];
    char unit[32];
} MashedupAuParamInfo;

// Fixed 2-buffer non-interleaved stereo AudioBufferList on the stack (zero heap allocations!).
typedef struct {
    UInt32 mNumberBuffers;
    AudioBuffer mBuffers[2];
} MashedupStereoABL;

// -----------------------------------------------------------------------------
// Window Close Delegate (tracks user closing floating AU or VST3 editor window)
// -----------------------------------------------------------------------------

typedef void (*MashedupWindowCloseCallback)(void *ctx);

@interface MashedupPluginWindowDelegate : NSObject <NSWindowDelegate>
@property (nonatomic, assign) _Atomic(bool) *openFlag;
@property (nonatomic, assign) MashedupWindowCloseCallback closeCb;
@property (nonatomic, assign) void *closeCtx;
@end

@implementation MashedupPluginWindowDelegate
- (void)windowWillClose:(NSNotification *)notification {
    (void)notification;
    if (self.openFlag != NULL) {
        atomic_store_explicit(self.openFlag, false, memory_order_release);
    }
    if (self.closeCb != NULL) {
        MashedupWindowCloseCallback cb = self.closeCb;
        void *ctx = self.closeCtx;
        self.closeCb = NULL;
        self.closeCtx = NULL;
        cb(ctx);
    }
}
@end

// -----------------------------------------------------------------------------
// Main-thread synchronization helper
// -----------------------------------------------------------------------------

typedef void (*MashedupMainThreadFn)(void *ctx);

void mashedup_run_on_main_sync(MashedupMainThreadFn fn, void *ctx) {
    if (fn == NULL) return;
    if ([NSThread isMainThread]) {
        fn(ctx);
    } else {
        dispatch_sync(dispatch_get_main_queue(), ^{
            fn(ctx);
        });
    }
}

// -----------------------------------------------------------------------------
// Shared Floating NSWindow Helper for VST3 Editors
// -----------------------------------------------------------------------------

typedef struct {
    void *window_ref;       // retained NSWindow*
    void *delegate_ref;     // retained MashedupPluginWindowDelegate*
    void *content_view_ptr; // unowned NSView* (owned by NSWindow)
    _Atomic(bool) is_open;
} MashedupVst3Window;

void *mashedup_vst3_window_open(
    const char *title_utf8,
    int32_t width,
    int32_t height,
    MashedupWindowCloseCallback on_close,
    void *close_ctx,
    void **out_ns_view
) {
    if (out_ns_view != NULL) {
        *out_ns_view = NULL;
    }

    MashedupVst3Window *handle = (MashedupVst3Window *)calloc(1, sizeof(MashedupVst3Window));
    if (handle == NULL) {
        return NULL;
    }

    int32_t w = width > 100 ? width : 820;
    int32_t h = height > 80 ? height : 540;
    NSString *titleStr = title_utf8 != NULL
        ? [NSString stringWithUTF8String:title_utf8]
        : @"VST3 Plugin";
    if (titleStr == nil) titleStr = @"VST3 Plugin";

    void (^createBlock)(void) = ^{
        NSRect frame = NSMakeRect(0, 0, (CGFloat)w, (CGFloat)h);
        NSWindowStyleMask style =
            NSWindowStyleMaskTitled |
            NSWindowStyleMaskClosable |
            NSWindowStyleMaskMiniaturizable |
            NSWindowStyleMaskResizable;

        NSWindow *win = [[NSWindow alloc] initWithContentRect:frame
                                                    styleMask:style
                                                      backing:NSBackingStoreBuffered
                                                        defer:NO];
        [win setTitle:titleStr];
        [win setReleasedWhenClosed:NO];
        [win setLevel:NSFloatingWindowLevel];
        [win setHidesOnDeactivate:YES];
        [win center];

        MashedupPluginWindowDelegate *del = [[MashedupPluginWindowDelegate alloc] init];
        del.openFlag = &handle->is_open;
        del.closeCb = on_close;
        del.closeCtx = close_ctx;
        [win setDelegate:del];

        NSView *contentView = [[NSView alloc] initWithFrame:frame];
        [contentView setAutoresizingMask:NSViewWidthSizable | NSViewHeightSizable];
        [win setContentView:contentView];

        handle->window_ref = (__bridge_retained void *)win;
        handle->delegate_ref = (__bridge_retained void *)del;
        handle->content_view_ptr = (__bridge void *)contentView;
        atomic_store_explicit(&handle->is_open, true, memory_order_release);

        [win makeKeyAndOrderFront:nil];
        if (out_ns_view != NULL) {
            *out_ns_view = handle->content_view_ptr;
        }
    };

    if ([NSThread isMainThread]) {
        createBlock();
    } else {
        dispatch_sync(dispatch_get_main_queue(), createBlock);
    }

    return handle;
}

void mashedup_vst3_window_resize(void *win_ptr, int32_t width, int32_t height) {
    if (win_ptr == NULL || width <= 0 || height <= 0) return;
    MashedupVst3Window *handle = (MashedupVst3Window *)win_ptr;
    void (^resizeBlock)(void) = ^{
        if (handle->window_ref == NULL) return;
        NSWindow *win = (__bridge NSWindow *)handle->window_ref;
        [win setContentSize:NSMakeSize((CGFloat)width, (CGFloat)height)];
    };
    if ([NSThread isMainThread]) {
        resizeBlock();
    } else {
        dispatch_async(dispatch_get_main_queue(), resizeBlock);
    }
}

void mashedup_vst3_window_bring_to_front(void *win_ptr) {
    if (win_ptr == NULL) return;
    MashedupVst3Window *handle = (MashedupVst3Window *)win_ptr;
    void (^frontBlock)(void) = ^{
        if (handle->window_ref == NULL) return;
        NSWindow *win = (__bridge NSWindow *)handle->window_ref;
        [win makeKeyAndOrderFront:nil];
    };
    if ([NSThread isMainThread]) {
        frontBlock();
    } else {
        dispatch_async(dispatch_get_main_queue(), frontBlock);
    }
}

uint8_t mashedup_vst3_window_is_open(void *win_ptr) {
    if (win_ptr == NULL) return 0;
    MashedupVst3Window *handle = (MashedupVst3Window *)win_ptr;
    return atomic_load_explicit(&handle->is_open, memory_order_acquire) ? 1 : 0;
}

void mashedup_vst3_window_close(void *win_ptr) {
    if (win_ptr == NULL) return;
    MashedupVst3Window *handle = (MashedupVst3Window *)win_ptr;

    void (^closeBlock)(void) = ^{
        if (handle->delegate_ref != NULL) {
            MashedupPluginWindowDelegate *del = (__bridge MashedupPluginWindowDelegate *)handle->delegate_ref;
            // Suppress recursive callback when closed programmatically
            del.closeCb = NULL;
            del.closeCtx = NULL;
            del.openFlag = NULL;
        }
        if (handle->window_ref != NULL) {
            NSWindow *win = (__bridge_transfer NSWindow *)handle->window_ref;
            handle->window_ref = NULL;
            [win setDelegate:nil];
            [win orderOut:nil];
            [win close];
        }
        if (handle->delegate_ref != NULL) {
            MashedupPluginWindowDelegate *del = (__bridge_transfer MashedupPluginWindowDelegate *)handle->delegate_ref;
            handle->delegate_ref = NULL;
            (void)del;
        }
        handle->content_view_ptr = NULL;
        atomic_store_explicit(&handle->is_open, false, memory_order_release);
    };

    if ([NSThread isMainThread]) {
        closeBlock();
    } else {
        dispatch_sync(dispatch_get_main_queue(), closeBlock);
    }

    free(handle);
}

// -----------------------------------------------------------------------------
// Audio Unit Discovery
// -----------------------------------------------------------------------------

static void copy_nsstring_utf8(NSString *str, char *dst, size_t dst_len) {
    if (dst == NULL || dst_len == 0) return;
    dst[0] = '\0';
    if (str == nil) return;
    const char *utf8 = [str UTF8String];
    if (utf8 == NULL) return;
    strncpy(dst, utf8, dst_len - 1);
    dst[dst_len - 1] = '\0';
}

uint32_t mashedup_au_scan(MashedupAuDescriptor *out_list, uint32_t max_count) {
    if (out_list == NULL || max_count == 0) return 0;

    @autoreleasepool {
        AVAudioUnitComponentManager *mgr = [AVAudioUnitComponentManager sharedAudioUnitComponentManager];
        AudioComponentDescription anyDesc = {0, 0, 0, 0, 0};
        NSArray<AVAudioUnitComponent *> *allComps = [mgr componentsMatchingDescription:anyDesc];

        uint32_t count = 0;
        for (AVAudioUnitComponent *comp in allComps) {
            if (count >= max_count) break;
            AudioComponentDescription d = comp.audioComponentDescription;

            uint8_t is_inst = 0;
            if (d.componentType == kAudioUnitType_MusicDevice) {
                is_inst = 1;
            } else if (d.componentType == kAudioUnitType_Effect ||
                       d.componentType == kAudioUnitType_MusicEffect) {
                is_inst = 0;
            } else {
                continue;
            }

            MashedupAuDescriptor *slot = &out_list[count];
            memset(slot, 0, sizeof(*slot));
            slot->au_type = d.componentType;
            slot->au_subtype = d.componentSubType;
            slot->au_manufacturer = d.componentManufacturer;
            slot->is_instrument = is_inst;
            slot->has_custom_ui = comp.hasCustomView ? 1 : 0;
            copy_nsstring_utf8(comp.name, slot->name, sizeof(slot->name));
            copy_nsstring_utf8(comp.manufacturerName, slot->manufacturer, sizeof(slot->manufacturer));
            copy_nsstring_utf8(comp.versionString, slot->version, sizeof(slot->version));
            count++;
        }
        return count;
    }
}

// -----------------------------------------------------------------------------
// Audio Unit Instance Wrapper
// -----------------------------------------------------------------------------

typedef struct {
    void *au_ref;                  // retained AUAudioUnit*
    void *render_block_ref;        // retained AURenderBlock (copied block)
    void *midi_block_ref;          // retained AUScheduleMIDIEventBlock (optional)
    void *pull_input_block_ref;    // retained AURenderPullInputBlock (effects only)
    void *window_ref;              // retained NSWindow* (when editor open)
    void *delegate_ref;            // retained MashedupPluginWindowDelegate*
    void *view_controller_ref;     // retained NSViewController*
    double sample_rate;
    uint32_t max_frames;
    uint8_t is_instrument;
    uint8_t has_input_bus;
    _Atomic(bool) editor_open;
    _Atomic(bool) destroyed;

    // Written exclusively on the audio render thread right before invoking `render_block`:
    MashedupPluginTransport transport;
    const float *cur_in_l;
    const float *cur_in_r;
    uint32_t cur_in_frames;
    float *scratch_in_l;
    float *scratch_in_r;
} MashedupAuInstance;

static void write_err(char *err_buf, size_t err_len, NSString *msg) {
    if (err_buf == NULL || err_len == 0) return;
    copy_nsstring_utf8(msg ?: @"Unknown Audio Unit error", err_buf, err_len);
}

// When AudioToolbox returns a generic error (like OSStatus -1), probe the component bundle's
// binary with dlopen() so missing frameworks/dylibs, bad architectures, or code-signing blocks
// are surfaced as a clear diagnostic message.
static NSString *diagnose_au_load_failure(AudioComponentDescription desc, NSString *baseMsg) {
    AVAudioUnitComponentManager *mgr = [AVAudioUnitComponentManager sharedAudioUnitComponentManager];
    AVAudioUnitComponent *comp = [mgr componentsMatchingDescription:desc].firstObject;
    if (comp == nil || comp.componentURL == nil) {
        return baseMsg;
    }

    NSBundle *bundle = [NSBundle bundleWithURL:comp.componentURL];
    NSString *execPath = bundle.executablePath;
    if (execPath == nil || execPath.length == 0) {
        return baseMsg;
    }

    void *handle = dlopen(execPath.fileSystemRepresentation, RTLD_LAZY | RTLD_LOCAL);
    if (handle != NULL) {
        dlclose(handle);
        return baseMsg;
    }

    const char *rawErr = dlerror();
    if (rawErr == NULL || rawErr[0] == '\0') {
        return baseMsg;
    }

    NSString *dlStr = [NSString stringWithUTF8String:rawErr];
    if (dlStr == nil || dlStr.length == 0) {
        return baseMsg;
    }

    NSRange missingRange = [dlStr rangeOfString:@"Library not loaded: "];
    if (missingRange.location != NSNotFound) {
        NSString *after = [dlStr substringFromIndex:NSMaxRange(missingRange)];
        NSRange nl = [after rangeOfCharacterFromSet:[NSCharacterSet newlineCharacterSet]];
        NSString *libPath = nl.location != NSNotFound ? [after substringToIndex:nl.location] : after;
        libPath = [libPath stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
        if (libPath.length > 0) {
            return [NSString stringWithFormat:@"Missing required library/framework: %@ (%@)", libPath, baseMsg];
        }
    }

    // Strip the verbose "dlopen(<path>, 0x...): " prefix and keep the first diagnostic line.
    NSString *detail = dlStr;
    NSRange colonRange = [detail rangeOfString:@"): "];
    if (colonRange.location != NSNotFound) {
        detail = [detail substringFromIndex:NSMaxRange(colonRange)];
    }
    NSRange nl = [detail rangeOfCharacterFromSet:[NSCharacterSet newlineCharacterSet]];
    if (nl.location != NSNotFound) {
        detail = [detail substringToIndex:nl.location];
    }
    detail = [detail stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
    if (detail.length > 0) {
        return [NSString stringWithFormat:@"%@ (%@)", detail, baseMsg];
    }
    return baseMsg;
}

void *mashedup_au_create(
    uint32_t au_type,
    uint32_t au_subtype,
    uint32_t au_manufacturer,
    double sample_rate,
    uint32_t max_frames,
    char *err_buf,
    size_t err_len
) {
    @autoreleasepool {
        if (sample_rate < 8000.0) sample_rate = 44100.0;
        if (max_frames < 64) max_frames = 512;
        if (max_frames > 4096) max_frames = 4096;

        AudioComponentDescription desc = {
            .componentType = au_type,
            .componentSubType = au_subtype,
            .componentManufacturer = au_manufacturer,
            .componentFlags = 0,
            .componentFlagsMask = 0
        };

        __block AUAudioUnit *instantiated = nil;
        __block NSError *instError = nil;
        __block _Atomic(bool) finished = false;
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);

        [AUAudioUnit instantiateWithComponentDescription:desc
                                                 options:0
                                       completionHandler:^(AUAudioUnit * _Nullable audioUnit, NSError * _Nullable error) {
            instantiated = audioUnit;
            instError = error;
            atomic_store_explicit(&finished, true, memory_order_release);
            dispatch_semaphore_signal(sem);
        }];

        if ([NSThread isMainThread]) {
            NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:10.0];
            while (!atomic_load_explicit(&finished, memory_order_acquire)) {
                if ([deadline timeIntervalSinceNow] <= 0.0) {
                    break;
                }
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.005, true);
            }
        } else {
            dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(10 * NSEC_PER_SEC)));
        }

        if (instantiated == nil) {
            NSString *msg = instError != nil
                ? diagnose_au_load_failure(desc, instError.localizedDescription)
                : @"Timed out instantiating Audio Unit";
            write_err(err_buf, err_len, msg);
            return NULL;
        }

        MashedupAuInstance *inst = (MashedupAuInstance *)calloc(1, sizeof(MashedupAuInstance));
        if (inst == NULL) {
            write_err(err_buf, err_len, @"Out of memory allocating AU wrapper");
            return NULL;
        }

        inst->sample_rate = sample_rate;
        inst->max_frames = max_frames;
        inst->is_instrument = (au_type == kAudioUnitType_MusicDevice) ? 1 : 0;
        inst->transport.sample_rate = sample_rate;
        inst->transport.bpm = 124.0;
        inst->transport.playing = 0;

        inst->scratch_in_l = (float *)calloc(max_frames, sizeof(float));
        inst->scratch_in_r = (float *)calloc(max_frames, sizeof(float));

        AVAudioFormat *stereoFormat = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:sample_rate channels:2];
        NSError *fmtErr = nil;

        if (instantiated.outputBusses.count > 0) {
            AUAudioUnitBus *outBus = instantiated.outputBusses[0];
            [outBus setFormat:stereoFormat error:&fmtErr];
            outBus.enabled = YES;
        }
        if (instantiated.inputBusses.count > 0 && !inst->is_instrument) {
            AUAudioUnitBus *inBus = instantiated.inputBusses[0];
            [inBus setFormat:stereoFormat error:&fmtErr];
            inBus.enabled = YES;
            inst->has_input_bus = 1;
        } else {
            inst->has_input_bus = 0;
        }

        instantiated.maximumFramesToRender = max_frames;

        // Wire zero-alloc Musical Context & Transport State callbacks for beat-synced FX & Instruments
        MashedupAuInstance *rawInst = inst;
        instantiated.musicalContextBlock = ^BOOL(
            double * _Nullable currentTempo,
            double * _Nullable timeSignatureNumerator,
            NSInteger * _Nullable timeSignatureDenominator,
            double * _Nullable currentBeatPosition,
            NSInteger * _Nullable sampleOffsetToNextBeat,
            double * _Nullable currentMeasureDownbeatPosition
        ) {
            double bpm = rawInst->transport.bpm > 1.0 ? rawInst->transport.bpm : 124.0;
            double beat = rawInst->transport.beat_position;
            double bar = rawInst->transport.bar_position;
            if (currentTempo) *currentTempo = bpm;
            if (timeSignatureNumerator) *timeSignatureNumerator = 4.0;
            if (timeSignatureDenominator) *timeSignatureDenominator = 4;
            if (currentBeatPosition) *currentBeatPosition = beat;
            if (sampleOffsetToNextBeat) {
                double frac = beat - floor(beat);
                double remBeats = 1.0 - frac;
                double samplesPerBeat = (60.0 / bpm) * rawInst->sample_rate;
                *sampleOffsetToNextBeat = (NSInteger)(remBeats * samplesPerBeat);
            }
            if (currentMeasureDownbeatPosition) *currentMeasureDownbeatPosition = bar;
            return YES;
        };

        instantiated.transportStateBlock = ^BOOL(
            AUHostTransportStateFlags * _Nullable transportStateFlags,
            double * _Nullable currentSamplePosition,
            double * _Nullable cycleStartBeatPosition,
            double * _Nullable cycleEndBeatPosition
        ) {
            AUHostTransportStateFlags flags = 0;
            if (rawInst->transport.playing) {
                flags |= AUHostTransportStateMoving;
            }
            if (transportStateFlags) *transportStateFlags = flags;
            if (currentSamplePosition) *currentSamplePosition = (double)rawInst->transport.sample_time;
            if (cycleStartBeatPosition) *cycleStartBeatPosition = 0.0;
            if (cycleEndBeatPosition) *cycleEndBeatPosition = 0.0;
            return YES;
        };

        NSError *allocErr = nil;
        if (![instantiated allocateRenderResourcesAndReturnError:&allocErr]) {
            write_err(err_buf, err_len, allocErr.localizedDescription ?: @"allocateRenderResources failed");
            free(inst->scratch_in_l);
            free(inst->scratch_in_r);
            free(inst);
            return NULL;
        }

        AURenderBlock renderBlock = [instantiated renderBlock];
        if (renderBlock == nil) {
            [instantiated deallocateRenderResources];
            write_err(err_buf, err_len, @"Audio Unit returned nil renderBlock");
            free(inst->scratch_in_l);
            free(inst->scratch_in_r);
            free(inst);
            return NULL;
        }

        AUScheduleMIDIEventBlock midiBlock = [instantiated scheduleMIDIEventBlock];

        // Pre-capture the pull-input block once off-thread so `mashedup_au_process` does zero allocs!
        AURenderPullInputBlock pullBlock = ^AUAudioUnitStatus(
            AudioUnitRenderActionFlags *actionFlags,
            const AudioTimeStamp *timestamp,
            AUAudioFrameCount frameCount,
            NSInteger inputBusNumber,
            AudioBufferList *inputData
        ) {
            (void)actionFlags;
            (void)timestamp;
            (void)inputBusNumber;
            if (inputData == NULL) return kAudio_ParamError;
            uint32_t copyFrames = frameCount < rawInst->cur_in_frames ? frameCount : rawInst->cur_in_frames;
            uint32_t maxCopy = copyFrames < rawInst->max_frames ? copyFrames : rawInst->max_frames;

            if (inputData->mNumberBuffers >= 2) {
                float *dstL = (float *)inputData->mBuffers[0].mData;
                float *dstR = (float *)inputData->mBuffers[1].mData;
                if (dstL == NULL) {
                    dstL = rawInst->scratch_in_l;
                    inputData->mBuffers[0].mData = dstL;
                }
                if (dstR == NULL) {
                    dstR = rawInst->scratch_in_r;
                    inputData->mBuffers[1].mData = dstR;
                }
                if (rawInst->cur_in_l != NULL && maxCopy > 0) {
                    memcpy(dstL, rawInst->cur_in_l, (size_t)maxCopy * sizeof(float));
                } else {
                    memset(dstL, 0, (size_t)frameCount * sizeof(float));
                }
                if (rawInst->cur_in_r != NULL && maxCopy > 0) {
                    memcpy(dstR, rawInst->cur_in_r, (size_t)maxCopy * sizeof(float));
                } else {
                    memset(dstR, 0, (size_t)frameCount * sizeof(float));
                }
                if (frameCount > maxCopy) {
                    memset(dstL + maxCopy, 0, (size_t)(frameCount - maxCopy) * sizeof(float));
                    memset(dstR + maxCopy, 0, (size_t)(frameCount - maxCopy) * sizeof(float));
                }
                inputData->mBuffers[0].mDataByteSize = frameCount * sizeof(float);
                inputData->mBuffers[1].mDataByteSize = frameCount * sizeof(float);
            } else if (inputData->mNumberBuffers == 1) {
                float *dst = (float *)inputData->mBuffers[0].mData;
                if (dst == NULL) {
                    dst = rawInst->scratch_in_l;
                    inputData->mBuffers[0].mData = dst;
                }
                if (rawInst->cur_in_l != NULL && maxCopy > 0) {
                    memcpy(dst, rawInst->cur_in_l, (size_t)maxCopy * sizeof(float));
                } else {
                    memset(dst, 0, (size_t)frameCount * sizeof(float));
                }
                if (frameCount > maxCopy) {
                    memset(dst + maxCopy, 0, (size_t)(frameCount - maxCopy) * sizeof(float));
                }
                inputData->mBuffers[0].mDataByteSize = frameCount * sizeof(float);
            }
            return noErr;
        };

        inst->au_ref = (__bridge_retained void *)instantiated;
        inst->render_block_ref = (__bridge_retained void *)[renderBlock copy];
        inst->midi_block_ref = midiBlock != nil ? (__bridge_retained void *)[midiBlock copy] : NULL;
        inst->pull_input_block_ref = (__bridge_retained void *)[pullBlock copy];

        return inst;
    }
}

// Strict zero-allocation real-time audio callback entry point!
int32_t mashedup_au_process(
    void *inst_ptr,
    const float *in_l,
    const float *in_r,
    float *out_l,
    float *out_r,
    uint32_t frames,
    const MashedupPluginTransport *transport,
    const MashedupMidiEvent *midi_events,
    uint32_t midi_count
) {
    if (inst_ptr == NULL || out_l == NULL || out_r == NULL || frames == 0) {
        return -1;
    }
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;
    if (atomic_load_explicit(&inst->destroyed, memory_order_acquire)) {
        memset(out_l, 0, (size_t)frames * sizeof(float));
        memset(out_r, 0, (size_t)frames * sizeof(float));
        return -1;
    }

    if (frames > inst->max_frames) {
        frames = inst->max_frames;
    }

    if (transport != NULL) {
        inst->transport = *transport;
    }

    // Deliver any real-time MIDI events (NoteOn / NoteOff / CC)
    if (midi_events != NULL && midi_count > 0 && inst->midi_block_ref != NULL) {
        AUScheduleMIDIEventBlock midiBlock = (__bridge AUScheduleMIDIEventBlock)inst->midi_block_ref;
        for (uint32_t i = 0; i < midi_count; i++) {
            uint8_t msg[3] = {
                midi_events[i].status,
                midi_events[i].data1,
                midi_events[i].data2
            };
            uint8_t hi = msg[0] & 0xF0;
            NSInteger len = (hi == 0xC0 || hi == 0xD0) ? 2 : 3;
            AUEventSampleTime when = AUEventSampleTimeImmediate + (AUEventSampleTime)midi_events[i].sample_offset;
            midiBlock(when, 0, len, msg);
        }
    }

    inst->cur_in_l = in_l;
    inst->cur_in_r = in_r;
    inst->cur_in_frames = frames;

    memset(out_l, 0, (size_t)frames * sizeof(float));
    memset(out_r, 0, (size_t)frames * sizeof(float));

    MashedupStereoABL outAbl;
    outAbl.mNumberBuffers = 2;
    outAbl.mBuffers[0].mNumberChannels = 1;
    outAbl.mBuffers[0].mDataByteSize = frames * (UInt32)sizeof(float);
    outAbl.mBuffers[0].mData = out_l;
    outAbl.mBuffers[1].mNumberChannels = 1;
    outAbl.mBuffers[1].mDataByteSize = frames * (UInt32)sizeof(float);
    outAbl.mBuffers[1].mData = out_r;

    AudioUnitRenderActionFlags flags = 0;
    AudioTimeStamp ts;
    memset(&ts, 0, sizeof(ts));
    ts.mFlags = kAudioTimeStampSampleTimeValid;
    ts.mSampleTime = (Float64)inst->transport.sample_time;

    AURenderBlock renderBlock = (__bridge AURenderBlock)inst->render_block_ref;
    AURenderPullInputBlock pullBlock = inst->has_input_bus
        ? (__bridge AURenderPullInputBlock)inst->pull_input_block_ref
        : nil;

    AUAudioUnitStatus st = renderBlock(
        &flags,
        &ts,
        frames,
        0,
        (AudioBufferList *)&outAbl,
        pullBlock
    );

    // Some plugins replace mBuffers[i].mData with an internal buffer pointer instead of writing in-place.
    if (st == noErr) {
        if (outAbl.mBuffers[0].mData != NULL && outAbl.mBuffers[0].mData != out_l) {
            memcpy(out_l, outAbl.mBuffers[0].mData, (size_t)frames * sizeof(float));
        }
        if (outAbl.mBuffers[1].mData != NULL && outAbl.mBuffers[1].mData != out_r) {
            memcpy(out_r, outAbl.mBuffers[1].mData, (size_t)frames * sizeof(float));
        }
    } else {
        memset(out_l, 0, (size_t)frames * sizeof(float));
        memset(out_r, 0, (size_t)frames * sizeof(float));
    }

    inst->cur_in_l = NULL;
    inst->cur_in_r = NULL;
    inst->cur_in_frames = 0;

    return (int32_t)st;
}

void mashedup_au_reset(void *inst_ptr) {
    if (inst_ptr == NULL) return;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;
    @autoreleasepool {
        AUAudioUnit *au = (__bridge AUAudioUnit *)inst->au_ref;
        [au reset];
    }
}

uint32_t mashedup_au_get_latency_samples(void *inst_ptr) {
    if (inst_ptr == NULL) return 0;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;
    @autoreleasepool {
        AUAudioUnit *au = (__bridge AUAudioUnit *)inst->au_ref;
        double latSec = au.latency;
        if (latSec <= 0.0 || !isfinite(latSec)) return 0;
        return (uint32_t)(latSec * inst->sample_rate + 0.5);
    }
}

// -----------------------------------------------------------------------------
// Native Floating Editor Window (AUv3 / AUv2 Cocoa View + AUGenericViewController fallback)
// -----------------------------------------------------------------------------

int32_t mashedup_au_open_editor(void *inst_ptr, const char *title_utf8) {
    if (inst_ptr == NULL) return -1;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;
    if (atomic_load_explicit(&inst->destroyed, memory_order_acquire)) return -1;

    NSString *title = title_utf8 != NULL
        ? [NSString stringWithUTF8String:title_utf8]
        : @"Audio Unit";
    if (title == nil) title = @"Audio Unit";

    void (^openBlock)(void) = ^{
        if (atomic_load_explicit(&inst->destroyed, memory_order_acquire)) return;

        // If already open, just bring window to front
        if (inst->window_ref != NULL && atomic_load_explicit(&inst->editor_open, memory_order_acquire)) {
            NSWindow *existing = (__bridge NSWindow *)inst->window_ref;
            [existing makeKeyAndOrderFront:nil];
            return;
        }

        // Clean up any stale closed window refs
        if (inst->window_ref != NULL) {
            NSWindow *oldWin = (__bridge_transfer NSWindow *)inst->window_ref;
            inst->window_ref = NULL;
            [oldWin setDelegate:nil];
            [oldWin close];
        }
        if (inst->delegate_ref != NULL) {
            id oldDel = (__bridge_transfer id)inst->delegate_ref;
            inst->delegate_ref = NULL;
            (void)oldDel;
        }
        if (inst->view_controller_ref != NULL) {
            id oldVc = (__bridge_transfer id)inst->view_controller_ref;
            inst->view_controller_ref = NULL;
            (void)oldVc;
        }

        AUAudioUnit *au = (__bridge AUAudioUnit *)inst->au_ref;
        [au requestViewControllerWithCompletionHandler:^(NSViewController * _Nullable viewController) {
            dispatch_async(dispatch_get_main_queue(), ^{
                if (atomic_load_explicit(&inst->destroyed, memory_order_acquire)) return;

                NSViewController *vc = viewController;
                if (vc == nil) {
                    AUGenericViewController *genericVc = [[AUGenericViewController alloc] init];
                    genericVc.auAudioUnit = au;
                    vc = genericVc;
                }

                NSView *pluginView = vc.view;
                NSSize prefSize = vc.preferredContentSize;
                if (prefSize.width < 100 || prefSize.height < 80) {
                    prefSize = pluginView.frame.size;
                }
                if (prefSize.width < 100) prefSize.width = 560;
                if (prefSize.height < 80) prefSize.height = 420;

                NSRect rect = NSMakeRect(0, 0, prefSize.width, prefSize.height);
                NSWindowStyleMask style =
                    NSWindowStyleMaskTitled |
                    NSWindowStyleMaskClosable |
                    NSWindowStyleMaskMiniaturizable |
                    NSWindowStyleMaskResizable;

                NSWindow *win = [[NSWindow alloc] initWithContentRect:rect
                                                            styleMask:style
                                                              backing:NSBackingStoreBuffered
                                                                defer:NO];
                [win setTitle:title];
                [win setReleasedWhenClosed:NO];
                [win setLevel:NSFloatingWindowLevel];
                [win setHidesOnDeactivate:YES];
                [win setContentViewController:vc];
                [win setContentSize:prefSize];
                [win center];

                MashedupPluginWindowDelegate *del = [[MashedupPluginWindowDelegate alloc] init];
                del.openFlag = &inst->editor_open;
                del.closeCb = NULL;
                del.closeCtx = NULL;
                [win setDelegate:del];

                inst->view_controller_ref = (__bridge_retained void *)vc;
                inst->delegate_ref = (__bridge_retained void *)del;
                inst->window_ref = (__bridge_retained void *)win;
                atomic_store_explicit(&inst->editor_open, true, memory_order_release);

                [win makeKeyAndOrderFront:nil];
            });
        }];
    };

    if ([NSThread isMainThread]) {
        openBlock();
    } else {
        dispatch_async(dispatch_get_main_queue(), openBlock);
    }
    return 0;
}

void mashedup_au_close_editor(void *inst_ptr) {
    if (inst_ptr == NULL) return;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;
    // Fast-path: if no editor window was ever created, never touch the main queue
    // (critical for headless / CLI / unit-test processes without an active AppKit runloop).
    if (!atomic_load_explicit(&inst->editor_open, memory_order_acquire) &&
        inst->window_ref == NULL &&
        inst->delegate_ref == NULL &&
        inst->view_controller_ref == NULL) {
        return;
    }

    void (^closeBlock)(void) = ^{
        if (inst->delegate_ref != NULL) {
            MashedupPluginWindowDelegate *del = (__bridge MashedupPluginWindowDelegate *)inst->delegate_ref;
            del.openFlag = NULL;
        }
        if (inst->window_ref != NULL) {
            NSWindow *win = (__bridge_transfer NSWindow *)inst->window_ref;
            inst->window_ref = NULL;
            [win setDelegate:nil];
            [win setContentViewController:nil];
            [win orderOut:nil];
            [win close];
        }
        if (inst->delegate_ref != NULL) {
            id del = (__bridge_transfer id)inst->delegate_ref;
            inst->delegate_ref = NULL;
            (void)del;
        }
        if (inst->view_controller_ref != NULL) {
            id vc = (__bridge_transfer id)inst->view_controller_ref;
            inst->view_controller_ref = NULL;
            (void)vc;
        }
        atomic_store_explicit(&inst->editor_open, false, memory_order_release);
    };

    if ([NSThread isMainThread]) {
        closeBlock();
    } else {
        dispatch_sync(dispatch_get_main_queue(), closeBlock);
    }
}

uint8_t mashedup_au_is_editor_open(void *inst_ptr) {
    if (inst_ptr == NULL) return 0;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;
    return atomic_load_explicit(&inst->editor_open, memory_order_acquire) ? 1 : 0;
}

// -----------------------------------------------------------------------------
// State Save / Restore (Binary Plist)
// -----------------------------------------------------------------------------

uint8_t *mashedup_au_get_state(void *inst_ptr, size_t *out_len) {
    if (out_len != NULL) *out_len = 0;
    if (inst_ptr == NULL) return NULL;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;

    @autoreleasepool {
        AUAudioUnit *au = (__bridge AUAudioUnit *)inst->au_ref;
        NSDictionary<NSString *, id> *state = au.fullState;
        if (state == nil) return NULL;

        NSError *err = nil;
        NSData *data = [NSPropertyListSerialization dataWithPropertyList:state
                                                                  format:NSPropertyListBinaryFormat_v1_0
                                                                 options:0
                                                                   error:&err];
        if (data == nil || data.length == 0) return NULL;

        uint8_t *buf = (uint8_t *)malloc(data.length);
        if (buf == NULL) return NULL;
        memcpy(buf, data.bytes, data.length);
        if (out_len != NULL) *out_len = data.length;
        return buf;
    }
}

void mashedup_au_free_bytes(uint8_t *ptr) {
    if (ptr != NULL) free(ptr);
}

int32_t mashedup_au_set_state(void *inst_ptr, const uint8_t *bytes, size_t len) {
    if (inst_ptr == NULL || bytes == NULL || len == 0) return -1;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;

    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:bytes length:len];
        NSError *err = nil;
        id plist = [NSPropertyListSerialization propertyListWithData:data
                                                             options:NSPropertyListImmutable
                                                              format:NULL
                                                               error:&err];
        if (![plist isKindOfClass:[NSDictionary class]]) {
            return -2;
        }
        AUAudioUnit *au = (__bridge AUAudioUnit *)inst->au_ref;
        au.fullState = (NSDictionary<NSString *, id> *)plist;
        return 0;
    }
}

// -----------------------------------------------------------------------------
// Parameters
// -----------------------------------------------------------------------------

uint32_t mashedup_au_get_params(void *inst_ptr, MashedupAuParamInfo *out_list, uint32_t max_count) {
    if (inst_ptr == NULL || out_list == NULL || max_count == 0) return 0;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;

    @autoreleasepool {
        AUAudioUnit *au = (__bridge AUAudioUnit *)inst->au_ref;
        NSArray<AUParameter *> *params = au.parameterTree.allParameters;
        if (params == nil) return 0;

        uint32_t count = 0;
        for (AUParameter *p in params) {
            if (count >= max_count) break;
            MashedupAuParamInfo *slot = &out_list[count];
            memset(slot, 0, sizeof(*slot));
            slot->address = (uint64_t)p.address;
            slot->min_value = p.minValue;
            slot->max_value = p.maxValue;
            slot->value = p.value;
            copy_nsstring_utf8(p.displayName, slot->name, sizeof(slot->name));
            copy_nsstring_utf8(p.unitName ?: @"", slot->unit, sizeof(slot->unit));
            count++;
        }
        return count;
    }
}

int32_t mashedup_au_set_param(void *inst_ptr, uint64_t address, float value) {
    if (inst_ptr == NULL) return -1;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;

    @autoreleasepool {
        AUAudioUnit *au = (__bridge AUAudioUnit *)inst->au_ref;
        AUParameter *param = [au.parameterTree parameterWithAddress:(AUParameterAddress)address];
        if (param == nil) return -2;
        param.value = value;
        return 0;
    }
}

// -----------------------------------------------------------------------------
// Teardown (ALWAYS called off the audio thread!)
// -----------------------------------------------------------------------------

void mashedup_au_destroy(void *inst_ptr) {
    if (inst_ptr == NULL) return;
    MashedupAuInstance *inst = (MashedupAuInstance *)inst_ptr;
    atomic_store_explicit(&inst->destroyed, true, memory_order_release);

    mashedup_au_close_editor(inst_ptr);

    @autoreleasepool {
        if (inst->au_ref != NULL) {
            AUAudioUnit *au = (__bridge_transfer AUAudioUnit *)inst->au_ref;
            inst->au_ref = NULL;
            au.musicalContextBlock = nil;
            au.transportStateBlock = nil;
            [au deallocateRenderResources];
        }
        if (inst->render_block_ref != NULL) {
            id blk = (__bridge_transfer id)inst->render_block_ref;
            inst->render_block_ref = NULL;
            (void)blk;
        }
        if (inst->midi_block_ref != NULL) {
            id blk = (__bridge_transfer id)inst->midi_block_ref;
            inst->midi_block_ref = NULL;
            (void)blk;
        }
        if (inst->pull_input_block_ref != NULL) {
            id blk = (__bridge_transfer id)inst->pull_input_block_ref;
            inst->pull_input_block_ref = NULL;
            (void)blk;
        }
        free(inst->scratch_in_l);
        free(inst->scratch_in_r);
        inst->scratch_in_l = NULL;
        inst->scratch_in_r = NULL;
        free(inst);
    }
}

// -----------------------------------------------------------------------------
// macOS CFBundle Loader Helper for VST3 (.vst3 bundles)
// -----------------------------------------------------------------------------

typedef bool (*MashedupVst3BundleEntryFn)(CFBundleRef);
typedef void *(*MashedupVst3GetFactoryFn)(void);

void *mashedup_vst3_load_bundle(
    const char *path_utf8,
    void **out_get_factory,
    char *err_buf,
    size_t err_len
) {
    if (out_get_factory != NULL) *out_get_factory = NULL;
    if (err_buf != NULL && err_len > 0) err_buf[0] = '\0';
    if (path_utf8 == NULL || path_utf8[0] == '\0') {
        write_err(err_buf, err_len, @"Empty VST3 bundle path");
        return NULL;
    }

    @autoreleasepool {
        CFURLRef url = CFURLCreateFromFileSystemRepresentation(
            kCFAllocatorDefault,
            (const UInt8 *)path_utf8,
            (CFIndex)strlen(path_utf8),
            true
        );
        if (url == NULL) {
            write_err(err_buf, err_len, @"Invalid VST3 bundle path");
            return NULL;
        }

        // Verify code signature BEFORE calling CFBundleLoadExecutable / dlopen.
        // On Apple Silicon (arm64), loading a Mach-O with invalid/tampered code pages
        // triggers an uncatchable kernel SIGKILL (CODESIGNING: Invalid Page) that
        // immediately terminates the entire host process.
        SecStaticCodeRef staticCode = NULL;
        OSStatus csCreateStatus = SecStaticCodeCreateWithPath(url, kSecCSDefaultFlags, &staticCode);
        if (csCreateStatus == errSecSuccess && staticCode != NULL) {
            SecCSFlags flags = (SecCSFlags)(kSecCSDoNotValidateResources | kSecCSNoNetworkAccess);
            OSStatus csStatus = SecStaticCodeCheckValidity(staticCode, flags, NULL);
            CFRelease(staticCode);
            if (csStatus != errSecSuccess) {
                CFStringRef reasonRef = SecCopyErrorMessageString(csStatus, NULL);
                NSString *reason = reasonRef != NULL ? (__bridge_transfer NSString *)reasonRef : @"invalid code signature";
                write_err(
                    err_buf,
                    err_len,
                    [NSString stringWithFormat:@"Invalid VST3 code signature (OSStatus %d: %@)", (int)csStatus, reason]
                );
                CFRelease(url);
                return NULL;
            }
        } else if (staticCode != NULL) {
            CFRelease(staticCode);
        }

        CFBundleRef bundle = CFBundleCreate(kCFAllocatorDefault, url);
        CFRelease(url);
        if (bundle == NULL) {
            write_err(err_buf, err_len, @"Failed to open VST3 bundle");
            return NULL;
        }

        CFErrorRef loadErr = NULL;
        if (!CFBundleLoadExecutableAndReturnError(bundle, &loadErr)) {
            NSString *msg = @"Failed to load VST3 executable";
            if (loadErr != NULL) {
                NSError *nsErr = (__bridge_transfer NSError *)loadErr;
                if (nsErr.localizedDescription.length > 0) {
                    msg = nsErr.localizedDescription;
                }
            }
            write_err(err_buf, err_len, msg);
            CFRelease(bundle);
            return NULL;
        }

        MashedupVst3BundleEntryFn entry =
            (MashedupVst3BundleEntryFn)CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleEntry"));
        if (entry != NULL) {
            if (!entry(bundle)) {
                write_err(err_buf, err_len, @"VST3 bundleEntry() returned false");
                CFRelease(bundle);
                return NULL;
            }
        }

        void *getFactory = CFBundleGetFunctionPointerForName(bundle, CFSTR("GetPluginFactory"));
        if (getFactory == NULL) {
            write_err(err_buf, err_len, @"VST3 bundle does not export GetPluginFactory");
            CFRelease(bundle);
            return NULL;
        }

        if (out_get_factory != NULL) {
            *out_get_factory = getFactory;
        }
        return (void *)bundle;
    }
}

