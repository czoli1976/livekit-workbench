import Metal
import QuartzCore
import SwiftUI
import UIKit

/// Routes decoded planar I420 frames from the Rust decode thread directly into
/// the matching participant's zero-copy 3-plane Metal YUV renderer.
final class RemoteFrameRouter {
    static let shared = RemoteFrameRouter()

    private final class WeakHost {
        weak var value: MetalVideoView?
        init(_ value: MetalVideoView) { self.value = value }
    }

    private let lock = NSLock()
    private var hosts: [String: WeakHost] = [:]

    func register(participantId: String, host: MetalVideoView) {
        lock.lock()
        hosts[participantId] = WeakHost(host)
        lock.unlock()
    }

    func unregister(participantId: String, host: MetalVideoView) {
        lock.lock()
        if hosts[participantId]?.value === host {
            hosts.removeValue(forKey: participantId)
        }
        lock.unlock()
    }

    func deliver(
        participantId: String,
        width: Int,
        height: Int,
        rotationDeg: Int,
        yPtr: UnsafePointer<UInt8>,
        yStride: Int,
        uPtr: UnsafePointer<UInt8>,
        uStride: Int,
        vPtr: UnsafePointer<UInt8>,
        vStride: Int
    ) {
        lock.lock()
        let host = hosts[participantId]?.value
        lock.unlock()
        host?.render(
            width: width,
            height: height,
            rotationDeg: rotationDeg,
            yPtr: yPtr,
            yStride: yStride,
            uPtr: uPtr,
            uStride: uStride,
            vPtr: vPtr,
            vStride: vStride
        )
    }
}

/// Shared Metal device, command queue, sampler, and compiled I420->RGB pipeline.
private final class MetalYuvContext {
    static let shared: MetalYuvContext? = MetalYuvContext()

    let device: MTLDevice
    let commandQueue: MTLCommandQueue
    let pipelineState: MTLRenderPipelineState
    let samplerState: MTLSamplerState

    private static let shaderSource = """
    #include <metal_stdlib>
    using namespace metal;

    struct Uniforms {
        float2 scale;
        int turn;
    };

    struct VertexOut {
        float4 position [[position]];
        float2 uv;
    };

    vertex VertexOut yuvVertex(uint vid [[vertex_id]],
                               constant Uniforms &u [[buffer(0)]]) {
        // Fullscreen quad (triangle strip): (-1,-1), (1,-1), (-1,1), (1,1)
        const float2 pos[4] = {
            float2(-1.0, -1.0),
            float2( 1.0, -1.0),
            float2(-1.0,  1.0),
            float2( 1.0,  1.0)
        };
        const float2 tc[4] = {
            float2(0.0, 1.0),
            float2(1.0, 1.0),
            float2(0.0, 0.0),
            float2(1.0, 0.0)
        };

        VertexOut out;
        out.position = float4(pos[vid] * u.scale, 0.0, 1.0);
        float2 p = tc[vid];
        if (u.turn == 1) {
            out.uv = float2(p.y, 1.0 - p.x);
        } else if (u.turn == 2) {
            out.uv = float2(1.0 - p.x, 1.0 - p.y);
        } else if (u.turn == 3) {
            out.uv = float2(1.0 - p.y, p.x);
        } else {
            out.uv = p;
        }
        return out;
    }

    fragment half4 yuvFragment(VertexOut in [[stage_in]],
                               texture2d<half> texY [[texture(0)]],
                               texture2d<half> texU [[texture(1)]],
                               texture2d<half> texV [[texture(2)]],
                               sampler s [[sampler(0)]]) {
        // BT.601 limited-range YCbCr -> RGB (matches Android GLES3 & libyuv)
        half y = texY.sample(s, in.uv).r - half(16.0 / 255.0);
        half u = texU.sample(s, in.uv).r - half(128.0 / 255.0);
        half v = texV.sample(s, in.uv).r - half(128.0 / 255.0);

        half r = clamp(half(1.164383) * y + half(1.596027) * v, half(0.0), half(1.0));
        half g = clamp(half(1.164383) * y - half(0.391762) * u - half(0.812968) * v, half(0.0), half(1.0));
        half b = clamp(half(1.164383) * y + half(2.017232) * u, half(0.0), half(1.0));
        return half4(r, g, b, half(1.0));
    }
    """

    private init?() {
        guard let device = MTLCreateSystemDefaultDevice(),
              let queue = device.makeCommandQueue()
        else { return nil }

        guard let library = try? device.makeLibrary(source: Self.shaderSource, options: nil),
              let vfn = library.makeFunction(name: "yuvVertex"),
              let ffn = library.makeFunction(name: "yuvFragment")
        else { return nil }

        let desc = MTLRenderPipelineDescriptor()
        desc.vertexFunction = vfn
        desc.fragmentFunction = ffn
        desc.colorAttachments[0].pixelFormat = .bgra8Unorm

        guard let pipeline = try? device.makeRenderPipelineState(descriptor: desc) else {
            return nil
        }

        let sdesc = MTLSamplerDescriptor()
        sdesc.minFilter = .linear
        sdesc.magFilter = .linear
        sdesc.sAddressMode = .clampToEdge
        sdesc.tAddressMode = .clampToEdge
        guard let sampler = device.makeSamplerState(descriptor: sdesc) else {
            return nil
        }

        self.device = device
        self.commandQueue = queue
        self.pipelineState = pipeline
        self.samplerState = sampler
    }
}

/// On-demand CAMetalLayer view that uploads dav2d's three I420 planes directly
/// into `.r8Unorm` Metal textures using the decoder's own strides (zero CPU
/// I420->NV12 or I420->BGRA conversion) and performs BT.601 YUV->RGB, rotation,
/// and aspect-fit letterboxing on the GPU.
final class MetalVideoView: UIView {
    override class var layerClass: AnyClass { CAMetalLayer.self }

    private struct Uniforms {
        var scaleX: Float
        var scaleY: Float
        var turn: Int32
        var pad: Int32 = 0
    }

    private struct PlaneSet {
        let y: MTLTexture
        let u: MTLTexture
        let v: MTLTexture
    }

    private static let maxInFlightFrames = 3
    private var metalLayer: CAMetalLayer { layer as! CAMetalLayer }
    private let renderLock = NSLock()
    private let inFlightSemaphore = DispatchSemaphore(value: maxInFlightFrames)
    private var planeRing: [PlaneSet] = []
    private var slotReaders: [Int] = []
    private var ringGeneration: UInt64 = 0
    private var ringIndex: Int = 0
    private var lastSubmittedIndex: Int = -1
    private var lastFrameMeta: (width: Int, height: Int, rotationDeg: Int)? = nil
    private var texSize: (Int, Int) = (0, 0)
    private var drawableSizeCached: CGSize = .zero

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = UIColor(red: 0.04, green: 0.05, blue: 0.07, alpha: 1.0)
        isOpaque = true
        if let ctx = MetalYuvContext.shared {
            metalLayer.device = ctx.device
        }
        metalLayer.pixelFormat = .bgra8Unorm
        metalLayer.framebufferOnly = true
        metalLayer.contentsScale = UIScreen.main.scale
        metalLayer.contentsGravity = .resizeAspect
    }

    func resetFrame() {
        renderLock.lock()
        lastSubmittedIndex = -1
        lastFrameMeta = nil
        renderLock.unlock()
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        // Wait until SwiftUI gives the view non-zero layout bounds so we never
        // present frame #0 into a temporary 1×1 square drawable.
        guard bounds.width >= 1, bounds.height >= 1 else {
            renderLock.lock()
            drawableSizeCached = .zero
            renderLock.unlock()
            return
        }
        let scale = window?.screen.scale ?? UIScreen.main.scale
        let pixelSize = CGSize(
            width: (bounds.width * scale).rounded(),
            height: (bounds.height * scale).rounded()
        )
        renderLock.lock()
        metalLayer.contentsScale = scale
        let sizeChanged = metalLayer.drawableSize != pixelSize
        if sizeChanged {
            metalLayer.drawableSize = pixelSize
        }
        drawableSizeCached = pixelSize
        let redrawReservation: (planes: PlaneSet, slotIndex: Int, generation: UInt64, meta: (width: Int, height: Int, rotationDeg: Int))?
        if sizeChanged && lastSubmittedIndex >= 0 && lastSubmittedIndex < planeRing.count, let meta = lastFrameMeta {
            slotReaders[lastSubmittedIndex] += 1
            redrawReservation = (planeRing[lastSubmittedIndex], lastSubmittedIndex, ringGeneration, meta)
        } else {
            redrawReservation = nil
        }
        renderLock.unlock()

        // Immediately re-letterbox the last decoded frame into the new drawable
        // size so UI layout transitions (join, 1:1 <-> Grid, rotation) never
        // briefly stretch the previous drawable.
        if let res = redrawReservation {
            presentPlanes(
                planes: res.planes,
                slotIndex: res.slotIndex,
                generation: res.generation,
                width: res.meta.width,
                height: res.meta.height,
                rotationDeg: res.meta.rotationDeg
            )
        }
    }

    func render(
        width: Int,
        height: Int,
        rotationDeg: Int,
        yPtr: UnsafePointer<UInt8>,
        yStride: Int,
        uPtr: UnsafePointer<UInt8>,
        uStride: Int,
        vPtr: UnsafePointer<UInt8>,
        vStride: Int
    ) {
        guard width >= 2, height >= 2, yStride >= width else { return }
        guard let ctx = MetalYuvContext.shared else { return }

        let cw = (width + 1) / 2
        let ch = (height + 1) / 2
        guard uStride >= cw, vStride >= cw else { return }

        autoreleasepool {
            // Drop frame rather than stalling the decode thread if the GPU already has 3 in flight.
            guard inFlightSemaphore.wait(timeout: .now()) == .success else { return }

            renderLock.lock()
            let viewSize = drawableSizeCached
            guard viewSize.width >= 1, viewSize.height >= 1 else {
                renderLock.unlock()
                inFlightSemaphore.signal()
                return
            }

            ensureTextures(device: ctx.device, width: width, height: height, cw: cw, ch: ch)
            guard !planeRing.isEmpty else {
                renderLock.unlock()
                inFlightSemaphore.signal()
                return
            }

            // Pick a texture slot with zero active GPU readers so neither decode
            // uploads nor layout redraws overwrite a buffer still being sampled.
            var chosenIdx: Int?
            for offset in 0..<planeRing.count {
                let candidate = (ringIndex + offset) % planeRing.count
                if slotReaders[candidate] == 0 {
                    chosenIdx = candidate
                    break
                }
            }
            guard let currentIdx = chosenIdx else {
                renderLock.unlock()
                inFlightSemaphore.signal()
                return
            }
            let planes = planeRing[currentIdx]
            let currentGen = ringGeneration
            slotReaders[currentIdx] = 1
            ringIndex = (currentIdx + 1) % planeRing.count

            // Direct upload from dav2d planes with exact decoder row strides.
            planes.y.replace(
                region: MTLRegionMake2D(0, 0, width, height),
                mipmapLevel: 0,
                withBytes: yPtr,
                bytesPerRow: yStride
            )
            planes.u.replace(
                region: MTLRegionMake2D(0, 0, cw, ch),
                mipmapLevel: 0,
                withBytes: uPtr,
                bytesPerRow: uStride
            )
            planes.v.replace(
                region: MTLRegionMake2D(0, 0, cw, ch),
                mipmapLevel: 0,
                withBytes: vPtr,
                bytesPerRow: vStride
            )
            lastSubmittedIndex = currentIdx
            lastFrameMeta = (width, height, rotationDeg)
            renderLock.unlock()

            // Acquire drawable outside renderLock so CoreAnimation never blocks
            // layoutSubviews() or other threads.
            guard let drawable = metalLayer.nextDrawable(),
                  let cmdBuf = ctx.commandQueue.makeCommandBuffer()
            else {
                releaseSlot(index: currentIdx, generation: currentGen)
                inFlightSemaphore.signal()
                return
            }

            encodeAndCommit(
                ctx: ctx,
                drawable: drawable,
                cmdBuf: cmdBuf,
                planes: planes,
                slotIndex: currentIdx,
                generation: currentGen,
                width: width,
                height: height,
                rotationDeg: rotationDeg,
                signalSemaphore: true
            )
        }
    }

    private func presentPlanes(
        planes: PlaneSet,
        slotIndex: Int,
        generation: UInt64,
        width: Int,
        height: Int,
        rotationDeg: Int
    ) {
        guard let ctx = MetalYuvContext.shared else {
            releaseSlot(index: slotIndex, generation: generation)
            return
        }
        autoreleasepool {
            renderLock.lock()
            let canDraw = drawableSizeCached.width >= 1 && drawableSizeCached.height >= 1
            renderLock.unlock()
            guard canDraw,
                  let drawable = metalLayer.nextDrawable(),
                  let cmdBuf = ctx.commandQueue.makeCommandBuffer()
            else {
                releaseSlot(index: slotIndex, generation: generation)
                return
            }

            encodeAndCommit(
                ctx: ctx,
                drawable: drawable,
                cmdBuf: cmdBuf,
                planes: planes,
                slotIndex: slotIndex,
                generation: generation,
                width: width,
                height: height,
                rotationDeg: rotationDeg,
                signalSemaphore: false
            )
        }
    }

    private func releaseSlot(index: Int, generation: UInt64) {
        renderLock.lock()
        if ringGeneration == generation && index >= 0 && index < slotReaders.count && slotReaders[index] > 0 {
            slotReaders[index] -= 1
        }
        renderLock.unlock()
    }

    private func encodeAndCommit(
        ctx: MetalYuvContext,
        drawable: CAMetalDrawable,
        cmdBuf: MTLCommandBuffer,
        planes: PlaneSet,
        slotIndex: Int,
        generation: UInt64,
        width: Int,
        height: Int,
        rotationDeg: Int,
        signalSemaphore: Bool
    ) {
        let sem = inFlightSemaphore
        cmdBuf.addCompletedHandler { [weak self] _ in
            self?.releaseSlot(index: slotIndex, generation: generation)
            if signalSemaphore {
                sem.signal()
            }
        }

        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = drawable.texture
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].storeAction = .store
        pass.colorAttachments[0].clearColor = MTLClearColor(red: 0.04, green: 0.05, blue: 0.07, alpha: 1.0)

        guard let enc = cmdBuf.makeRenderCommandEncoder(descriptor: pass) else {
            releaseSlot(index: slotIndex, generation: generation)
            if signalSemaphore { inFlightSemaphore.signal() }
            return
        }

        // Always compute aspect-fit against the actual drawable texture dimensions
        // so the first frame and mid-transition frames never stretch.
        let turn = ((rotationDeg % 360) + 360) % 360 / 90
        let shownW = Float(turn % 2 == 1 ? height : width)
        let shownH = Float(turn % 2 == 1 ? width : height)
        let viewAspect = Float(drawable.texture.width) / Float(max(drawable.texture.height, 1))
        let videoAspect = shownW / max(shownH, 1.0)
        let scaleX: Float = videoAspect < viewAspect ? (videoAspect / viewAspect) : 1.0
        let scaleY: Float = videoAspect > viewAspect ? (viewAspect / videoAspect) : 1.0
        var uniforms = Uniforms(scaleX: scaleX, scaleY: scaleY, turn: Int32(turn))

        enc.setRenderPipelineState(ctx.pipelineState)
        enc.setVertexBytes(&uniforms, length: MemoryLayout<Uniforms>.stride, index: 0)
        enc.setFragmentTexture(planes.y, index: 0)
        enc.setFragmentTexture(planes.u, index: 1)
        enc.setFragmentTexture(planes.v, index: 2)
        enc.setFragmentSamplerState(ctx.samplerState, index: 0)
        enc.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
        enc.endEncoding()

        cmdBuf.present(drawable)
        cmdBuf.commit()
    }

    private func ensureTextures(device: MTLDevice, width: Int, height: Int, cw: Int, ch: Int) {
        if !planeRing.isEmpty && texSize.0 == width && texSize.1 == height {
            return
        }
        let makePlane = { (w: Int, h: Int) -> MTLTexture? in
            let desc = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: .r8Unorm,
                width: w,
                height: h,
                mipmapped: false
            )
            desc.usage = [.shaderRead]
            desc.storageMode = .shared
            return device.makeTexture(descriptor: desc)
        }
        var ring: [PlaneSet] = []
        ring.reserveCapacity(Self.maxInFlightFrames)
        for _ in 0..<Self.maxInFlightFrames {
            guard let y = makePlane(width, height),
                  let u = makePlane(cw, ch),
                  let v = makePlane(cw, ch)
            else {
                planeRing = []
                slotReaders = []
                ringGeneration &+= 1
                lastSubmittedIndex = -1
                texSize = (0, 0)
                return
            }
            ring.append(PlaneSet(y: y, u: u, v: v))
        }
        planeRing = ring
        slotReaders = Array(repeating: 0, count: ring.count)
        ringGeneration &+= 1
        lastSubmittedIndex = -1
        ringIndex = 0
        texSize = (width, height)
    }
}

struct RemoteVideoView: UIViewRepresentable {
    let participantId: String

    func makeCoordinator() -> Coordinator {
        Coordinator(participantId: participantId)
    }

    func makeUIView(context: Context) -> MetalVideoView {
        let view = MetalVideoView()
        context.coordinator.bind(participantId: participantId, view: view)
        return view
    }

    func updateUIView(_ uiView: MetalVideoView, context: Context) {
        context.coordinator.bind(participantId: participantId, view: uiView)
    }

    static func dismantleUIView(_ uiView: MetalVideoView, coordinator: Coordinator) {
        coordinator.unbind()
    }

    final class Coordinator {
        private var currentId: String
        private weak var view: MetalVideoView?

        init(participantId: String) {
            self.currentId = participantId
        }

        func bind(participantId: String, view: MetalVideoView) {
            let switchedParticipant = currentId != participantId
            if let existing = self.view, existing !== view || switchedParticipant {
                RemoteFrameRouter.shared.unregister(participantId: currentId, host: existing)
            }
            if switchedParticipant {
                view.resetFrame()
            }
            self.currentId = participantId
            self.view = view
            RemoteFrameRouter.shared.register(participantId: participantId, host: view)
        }

        func unbind() {
            if let existing = view {
                RemoteFrameRouter.shared.unregister(participantId: currentId, host: existing)
            }
            view = nil
        }
    }
}
