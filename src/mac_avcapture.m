#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>

typedef void (*WbFrameCb)(void *ctx, void *cvpb);

@interface WbAvCapDelegate : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate> {
@public
    WbFrameCb cb;
    void *ctx;
    atomic_bool stopped;
}
@end

@implementation WbAvCapDelegate
- (void)captureOutput:(AVCaptureOutput *)output
didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
       fromConnection:(AVCaptureConnection *)connection {
    (void)output;
    (void)connection;
    if (atomic_load(&stopped)) return;
    CVImageBufferRef pb = CMSampleBufferGetImageBuffer(sampleBuffer);
    if (pb == NULL || cb == NULL) return;
    // Retain (+1) for the Rust caller (transferred to NativeBuffer::from_cv_pixel_buffer).
    CVPixelBufferRetain(pb);
    cb(ctx, (void *)pb);
}
@end

@interface WbAvCapSession : NSObject {
@public
    AVCaptureSession *session;
    AVCaptureVideoDataOutput *output;
    WbAvCapDelegate *delegate;
    dispatch_queue_t queue;
}
@end

@implementation WbAvCapSession
@end

void *wb_avcap_start(
    const char *unique_id,
    uint32_t want_w,
    uint32_t want_h,
    uint32_t want_fps,
    WbFrameCb on_frame,
    void *ctx,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_fps
) {
    if (unique_id == NULL || on_frame == NULL || out_w == NULL || out_h == NULL || out_fps == NULL) {
        return NULL;
    }
    @autoreleasepool {
        NSString *uid = [NSString stringWithUTF8String:unique_id];
        AVCaptureDevice *device = [AVCaptureDevice deviceWithUniqueID:uid];
        if (!device) return NULL;

        NSError *err = nil;
        AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&err];
        if (!input || err != nil) return NULL;

        AVCaptureSession *session = [[AVCaptureSession alloc] init];
        if (![session canAddInput:input]) return NULL;
        [session addInput:input];

        AVCaptureVideoDataOutput *output = [[AVCaptureVideoDataOutput alloc] init];
        output.alwaysDiscardsLateVideoFrames = YES;
        // Native NV12 IOSurface-backed CVPixelBuffer (zero-copy into Metal / Vision / VideoToolbox).
        output.videoSettings = @{
            (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
        };
        if (![session canAddOutput:output]) return NULL;
        [session addOutput:output];

        AVCaptureConnection *conn = [output connectionWithMediaType:AVMediaTypeVideo];
        if (conn && conn.isVideoMirroringSupported) {
            conn.automaticallyAdjustsVideoMirroring = NO;
            conn.videoMirrored = NO;
        }

        // Select the format closest to want_w x want_h @ want_fps.
        AVCaptureDeviceFormat *best_fmt = nil;
        AVFrameRateRange *best_range = nil;
        int64_t best_dim_diff = INT64_MAX;
        double best_fps_diff = 1e9;
        uint32_t sel_w = want_w, sel_h = want_h, sel_fps = want_fps;

        for (AVCaptureDeviceFormat *fmt in device.formats) {
            CMVideoDimensions dims = CMVideoFormatDescriptionGetDimensions(fmt.formatDescription);
            if (dims.width <= 0 || dims.height <= 0) continue;
            int64_t dd = llabs((int64_t)dims.width - (int64_t)want_w) +
                         llabs((int64_t)dims.height - (int64_t)want_h);
            for (AVFrameRateRange *range in fmt.videoSupportedFrameRateRanges) {
                double rfps = range.maxFrameRate;
                double fd = fabs(rfps - (double)want_fps);
                if (dd < best_dim_diff || (dd == best_dim_diff && fd < best_fps_diff)) {
                    best_dim_diff = dd;
                    best_fps_diff = fd;
                    best_fmt = fmt;
                    best_range = range;
                    sel_w = (uint32_t)dims.width;
                    sel_h = (uint32_t)dims.height;
                    sel_fps = (uint32_t)(rfps + 0.5);
                }
            }
        }

        WbAvCapDelegate *delegate = [[WbAvCapDelegate alloc] init];
        delegate->cb = on_frame;
        delegate->ctx = ctx;
        atomic_init(&delegate->stopped, false);

        dispatch_queue_t queue = dispatch_queue_create("wb.avcap.nv12", DISPATCH_QUEUE_SERIAL);
        [output setSampleBufferDelegate:delegate queue:queue];

        if ([device lockForConfiguration:NULL]) {
            if (best_fmt && best_range) {
                device.activeFormat = best_fmt;
                device.activeVideoMinFrameDuration = best_range.minFrameDuration;
                device.activeVideoMaxFrameDuration = best_range.minFrameDuration;
            }
            [session startRunning];
            [device unlockForConfiguration];
        } else {
            [session startRunning];
        }

        // Report the actual active camera format rather than an unapplied selection.
        CMVideoDimensions activeDims =
            CMVideoFormatDescriptionGetDimensions(device.activeFormat.formatDescription);
        *out_w = (activeDims.width > 0) ? (uint32_t)activeDims.width : sel_w;
        *out_h = (activeDims.height > 0) ? (uint32_t)activeDims.height : sel_h;
        CMTime activeMin = device.activeVideoMinFrameDuration;
        if (CMTIME_IS_NUMERIC(activeMin) && activeMin.value > 0 && activeMin.timescale > 0) {
            *out_fps = (uint32_t)((double)activeMin.timescale / (double)activeMin.value + 0.5);
        } else {
            *out_fps = sel_fps;
        }

        WbAvCapSession *handle = [[WbAvCapSession alloc] init];
        handle->session = session;
        handle->output = output;
        handle->delegate = delegate;
        handle->queue = queue;
        return (void *)CFBridgingRetain(handle);
    }
}

void wb_avcap_stop(void *handle) {
    if (handle == NULL) return;
    @autoreleasepool {
        WbAvCapSession *h = CFBridgingRelease(handle);
        atomic_store(&h->delegate->stopped, true);
        [h->output setSampleBufferDelegate:nil queue:NULL];
        [h->session stopRunning];
        // Drain any in-flight callback before returning so caller may drop ctx safely.
        dispatch_sync(h->queue, ^{});
    }
}
