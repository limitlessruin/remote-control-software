import CoreGraphics
import CoreVideo
import Foundation
import Metal
import MetalKit
import SwiftUI

#if os(macOS)
import AppKit
#elseif os(iOS)
import UIKit
#endif

/// Computes aspect-ratio-preserving video layout and maps view points to normalized [0, 1] host coordinates.
public enum AspectFitMapper {
    /// Above this difference (e.g. a phone held upright) a stretched picture is unreadable.
    private static let maxStretch: CGFloat = 1.4

    public static func canStretch(videoSize: CGSize, viewSize: CGSize) -> Bool {
        guard videoSize.width > 0, videoSize.height > 0,
              viewSize.width > 0, viewSize.height > 0 else { return false }
        let ratio = (videoSize.width / videoSize.height) / (viewSize.width / viewSize.height)
        return max(ratio, 1 / ratio) <= maxStretch
    }

    /// `stretch` fills the whole view and gives up the aspect ratio, unless the shapes differ too much.
    public static func videoRect(videoSize: CGSize, viewSize: CGSize, stretch: Bool = false) -> CGRect {
        if stretch && canStretch(videoSize: videoSize, viewSize: viewSize) { return CGRect(origin: .zero, size: viewSize) }
        guard videoSize.width > 0, videoSize.height > 0,
              viewSize.width > 0, viewSize.height > 0 else {
            return CGRect(origin: .zero, size: viewSize)
        }
        let videoAspect = videoSize.width / videoSize.height
        let viewAspect = viewSize.width / viewSize.height

        let fittedSize: CGSize
        if videoAspect > viewAspect {
            fittedSize = CGSize(width: viewSize.width, height: viewSize.width / videoAspect)
        } else {
            fittedSize = CGSize(width: viewSize.height * videoAspect, height: viewSize.height)
        }
        let origin = CGPoint(
            x: (viewSize.width - fittedSize.width) * 0.5,
            y: (viewSize.height - fittedSize.height) * 0.5
        )
        return CGRect(origin: origin, size: fittedSize)
    }

    /// Maps a point in top-left-origin view coordinates into clamped [0.0, 1.0] normalized coordinates inside the video rect.
    public static func normalizedPoint(
        viewPoint: CGPoint,
        videoSize: CGSize,
        viewSize: CGSize,
        stretch: Bool = false
    ) -> (x: Float, y: Float) {
        let rect = videoRect(videoSize: videoSize, viewSize: viewSize, stretch: stretch)
        guard rect.width > 0, rect.height > 0 else { return (0.5, 0.5) }
        let nx = Float((viewPoint.x - rect.minX) / rect.width)
        let ny = Float((viewPoint.y - rect.minY) / rect.height)
        return (
            x: min(max(nx, 0.0), 1.0),
            y: min(max(ny, 0.0), 1.0)
        )
    }

    /// The inverse of `normalizedPoint`.
    public static func viewPoint(
        normalized: CGPoint,
        videoSize: CGSize,
        viewSize: CGSize,
        stretch: Bool = false
    ) -> CGPoint {
        let rect = videoRect(videoSize: videoSize, viewSize: viewSize, stretch: stretch)
        return CGPoint(x: rect.minX + normalized.x * rect.width, y: rect.minY + normalized.y * rect.height)
    }
}

/// Places the on-screen mouse next to the cursor, never on top of it and never off the screen.
public enum VirtualMouseLayout {
    public static func frame(cursor: CGPoint, size: CGSize, gap: CGFloat, margin: CGFloat,
                             in view: CGSize, wasOnLeft: Bool) -> (frame: CGRect, onLeft: Bool) {
        let needed = gap + size.width + margin
        let fitsRight = cursor.x + needed <= view.width
        let fitsLeft = cursor.x - needed >= 0
        // Only change sides when the current one runs out, or it would flicker around the middle.
        let onLeft = wasOnLeft ? (fitsLeft || !fitsRight) : (!fitsRight && fitsLeft)
        let x = onLeft ? cursor.x - gap - size.width : cursor.x + gap
        let y = min(max(cursor.y, margin), max(margin, view.height - size.height - margin))
        return (CGRect(origin: CGPoint(x: x, y: y), size: size), onLeft)
    }
}

/// Moves a cursor by finger travel, like a laptop trackpad: slow is precise, fast covers the screen.
public enum TrackpadMotion {
    public static func moved(_ cursor: CGPoint, by travel: CGPoint, speed: CGFloat, in rect: CGRect) -> CGPoint {
        guard rect.width > 0, rect.height > 0 else { return cursor }
        let gain = 1 + min(max(speed, 0) / 800, 1.5)
        return CGPoint(x: min(max(cursor.x + travel.x * gain / rect.width, 0), 1),
                       y: min(max(cursor.y + travel.y * gain / rect.height, 0), 1))
    }
}

/// Thread-safe latest-frame mailbox shared between VideoToolbox decode callbacks and Metal draw loop.
public final class MetalFrameStore: @unchecked Sendable {
    private let lock = NSLock()
    private var latestBuffer: CVPixelBuffer?
    private var sequence: UInt64 = 0
    private var videoSize: CGSize = .zero
    private var stretch = false

    public init() {}

    public func update(pixelBuffer: CVPixelBuffer) {
        let width = CGFloat(CVPixelBufferGetWidth(pixelBuffer))
        let height = CGFloat(CVPixelBufferGetHeight(pixelBuffer))
        lock.lock()
        latestBuffer = pixelBuffer
        videoSize = CGSize(width: width, height: height)
        sequence &+= 1
        lock.unlock()
    }

    public func clear() {
        lock.lock()
        latestBuffer = nil
        sequence &+= 1
        lock.unlock()
    }

    /// Fill the view instead of keeping the aspect ratio.
    public var stretchesToFill: Bool {
        get { lock.lock(); defer { lock.unlock() }; return stretch }
        set { lock.lock(); stretch = newValue; lock.unlock() }
    }

    public func currentVideoSize() -> CGSize {
        lock.lock()
        let size = videoSize
        lock.unlock()
        return size
    }

    public func snapshot() -> (buffer: CVPixelBuffer?, sequence: UInt64, size: CGSize) {
        lock.lock()
        let result = (latestBuffer, sequence, videoSize)
        lock.unlock()
        return result
    }
}

private struct AspectScaleUniforms {
    var scaleX: Float
    var scaleY: Float
}

private let rcsMetalShaderSource = """
#include <metal_stdlib>
using namespace metal;

struct VertexOut {
    float4 position [[position]];
    float2 texCoord;
};

struct AspectScaleUniforms {
    float scaleX;
    float scaleY;
};

vertex VertexOut rcsFullscreenVertex(
    uint vertexID [[vertex_id]],
    constant AspectScaleUniforms &uniforms [[buffer(0)]]
) {
    const float2 positions[4] = {
        float2(-1.0, -1.0),
        float2( 1.0, -1.0),
        float2(-1.0,  1.0),
        float2( 1.0,  1.0)
    };
    const float2 texCoords[4] = {
        float2(0.0, 1.0),
        float2(1.0, 1.0),
        float2(0.0, 0.0),
        float2(1.0, 0.0)
    };

    VertexOut out;
    float2 p = positions[vertexID];
    out.position = float4(p.x * uniforms.scaleX, p.y * uniforms.scaleY, 0.0, 1.0);
    out.texCoord = texCoords[vertexID];
    return out;
}

fragment float4 rcsNV12Fragment(
    VertexOut in [[stage_in]],
    texture2d<float, access::sample> yTexture [[texture(0)]],
    texture2d<float, access::sample> cbcrTexture [[texture(1)]]
) {
    constexpr sampler s(mag_filter::linear, min_filter::linear, address::clamp_to_edge);
    float y = yTexture.sample(s, in.texCoord).r;
    float2 cbcr = cbcrTexture.sample(s, in.texCoord).rg;

    // Video-range BT.709 / studio swing YCbCr -> RGB
    float yAdj = (y - (16.0 / 255.0)) * (255.0 / 219.0);
    float cb = cbcr.x - 0.5;
    float cr = cbcr.y - 0.5;

    float r = yAdj + 1.5748 * cr;
    float g = yAdj - 0.1873 * cb - 0.4681 * cr;
    float b = yAdj + 1.8556 * cb;
    return float4(saturate(float3(r, g, b)), 1.0);
}

fragment float4 rcsBGRAFragment(
    VertexOut in [[stage_in]],
    texture2d<float, access::sample> colorTexture [[texture(0)]]
) {
    constexpr sampler s(mag_filter::linear, min_filter::linear, address::clamp_to_edge);
    return float4(colorTexture.sample(s, in.texCoord).rgb, 1.0);
}
"""

public final class MetalVideoRenderer: NSObject, MTKViewDelegate {
    private let frameStore: MetalFrameStore
    private let device: MTLDevice
    private let commandQueue: MTLCommandQueue
    private var textureCache: CVMetalTextureCache?
    private var nv12Pipeline: MTLRenderPipelineState?
    private var bgraPipeline: MTLRenderPipelineState?

    private var lastRenderedSequence: UInt64 = 0
    private var lastDrawableSize: CGSize = .zero
    private var lastStretch = false

    public init?(frameStore: MetalFrameStore, device: MTLDevice? = MTLCreateSystemDefaultDevice()) {
        guard let device, let queue = device.makeCommandQueue() else {
            return nil
        }
        self.frameStore = frameStore
        self.device = device
        self.commandQueue = queue
        super.init()

        CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &textureCache)
        buildPipelines()
    }

    private func buildPipelines() {
        guard let library = try? device.makeLibrary(source: rcsMetalShaderSource, options: nil),
              let vertexFn = library.makeFunction(name: "rcsFullscreenVertex"),
              let nv12Fn = library.makeFunction(name: "rcsNV12Fragment"),
              let bgraFn = library.makeFunction(name: "rcsBGRAFragment") else {
            return
        }

        let nv12Desc = MTLRenderPipelineDescriptor()
        nv12Desc.vertexFunction = vertexFn
        nv12Desc.fragmentFunction = nv12Fn
        nv12Desc.colorAttachments[0].pixelFormat = .bgra8Unorm
        nv12Pipeline = try? device.makeRenderPipelineState(descriptor: nv12Desc)

        let bgraDesc = MTLRenderPipelineDescriptor()
        bgraDesc.vertexFunction = vertexFn
        bgraDesc.fragmentFunction = bgraFn
        bgraDesc.colorAttachments[0].pixelFormat = .bgra8Unorm
        bgraPipeline = try? device.makeRenderPipelineState(descriptor: bgraDesc)
    }

    public func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        lastDrawableSize = .zero
    }

    public func draw(in view: MTKView) {
        let snapshot = frameStore.snapshot()
        let stretch = frameStore.stretchesToFill
        let drawableSize = view.drawableSize
        guard drawableSize.width > 0, drawableSize.height > 0 else { return }

        // Avoid burning GPU cycles when no new frame has arrived and viewport didn't resize.
        if snapshot.sequence == lastRenderedSequence && drawableSize == lastDrawableSize && stretch == lastStretch {
            return
        }

        guard let renderPassDesc = view.currentRenderPassDescriptor,
              let drawable = view.currentDrawable,
              let commandBuffer = commandQueue.makeCommandBuffer(),
              let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: renderPassDesc) else {
            return
        }

        if let pixelBuffer = snapshot.buffer, let cache = textureCache {
            let width = CVPixelBufferGetWidth(pixelBuffer)
            let height = CVPixelBufferGetHeight(pixelBuffer)
            let rect = AspectFitMapper.videoRect(
                videoSize: CGSize(width: width, height: height),
                viewSize: drawableSize,
                stretch: stretch
            )
            var uniforms = AspectScaleUniforms(
                scaleX: Float(rect.width / drawableSize.width),
                scaleY: Float(rect.height / drawableSize.height)
            )

            let planeCount = CVPixelBufferGetPlaneCount(pixelBuffer)
            if planeCount >= 2, let nv12Pipeline {
                var yTexRef: CVMetalTexture?
                var uvTexRef: CVMetalTexture?
                let yW = CVPixelBufferGetWidthOfPlane(pixelBuffer, 0)
                let yH = CVPixelBufferGetHeightOfPlane(pixelBuffer, 0)
                let uvW = CVPixelBufferGetWidthOfPlane(pixelBuffer, 1)
                let uvH = CVPixelBufferGetHeightOfPlane(pixelBuffer, 1)

                let yStatus = CVMetalTextureCacheCreateTextureFromImage(
                    kCFAllocatorDefault, cache, pixelBuffer, nil, .r8Unorm, yW, yH, 0, &yTexRef
                )
                let uvStatus = CVMetalTextureCacheCreateTextureFromImage(
                    kCFAllocatorDefault, cache, pixelBuffer, nil, .rg8Unorm, uvW, uvH, 1, &uvTexRef
                )

                if yStatus == kCVReturnSuccess,
                   uvStatus == kCVReturnSuccess,
                   let yTexRef, let uvTexRef,
                   let yTexture = CVMetalTextureGetTexture(yTexRef),
                   let uvTexture = CVMetalTextureGetTexture(uvTexRef) {
                    encoder.setRenderPipelineState(nv12Pipeline)
                    encoder.setVertexBytes(&uniforms, length: MemoryLayout<AspectScaleUniforms>.stride, index: 0)
                    encoder.setFragmentTexture(yTexture, index: 0)
                    encoder.setFragmentTexture(uvTexture, index: 1)
                    encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
                }
            } else if let bgraPipeline {
                var bgraTexRef: CVMetalTexture?
                let status = CVMetalTextureCacheCreateTextureFromImage(
                    kCFAllocatorDefault, cache, pixelBuffer, nil, .bgra8Unorm, width, height, 0, &bgraTexRef
                )
                if status == kCVReturnSuccess,
                   let bgraTexRef,
                   let colorTexture = CVMetalTextureGetTexture(bgraTexRef) {
                    encoder.setRenderPipelineState(bgraPipeline)
                    encoder.setVertexBytes(&uniforms, length: MemoryLayout<AspectScaleUniforms>.stride, index: 0)
                    encoder.setFragmentTexture(colorTexture, index: 0)
                    encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
                }
            }
        }

        encoder.endEncoding()
        commandBuffer.present(drawable)
        commandBuffer.commit()

        lastRenderedSequence = snapshot.sequence
        lastDrawableSize = drawableSize
        lastStretch = stretch
    }
}

#if os(macOS)
public struct MetalVideoView: NSViewRepresentable {
    public let frameStore: MetalFrameStore
    public let preferredFPS: Int

    public init(frameStore: MetalFrameStore, preferredFPS: Int = 120) {
        self.frameStore = frameStore
        self.preferredFPS = preferredFPS
    }

    public final class Coordinator {
        var renderer: MetalVideoRenderer?
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public func makeNSView(context: Context) -> MTKView {
        let device = MTLCreateSystemDefaultDevice()
        let view = MTKView(frame: .zero, device: device)
        view.colorPixelFormat = .bgra8Unorm
        view.clearColor = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1)
        view.framebufferOnly = true
        view.isPaused = false
        view.enableSetNeedsDisplay = false
        view.preferredFramesPerSecond = preferredFPS
        if let renderer = MetalVideoRenderer(frameStore: frameStore, device: device) {
            context.coordinator.renderer = renderer
            view.delegate = renderer
        }
        return view
    }

    public func updateNSView(_ nsView: MTKView, context: Context) {
        let maxFps = nsView.window?.screen?.maximumFramesPerSecond ?? preferredFPS
        nsView.preferredFramesPerSecond = min(preferredFPS, max(60, maxFps))
    }
}
#elseif os(iOS)
public struct MetalVideoView: UIViewRepresentable {
    public let frameStore: MetalFrameStore
    public let preferredFPS: Int

    public init(frameStore: MetalFrameStore, preferredFPS: Int = 120) {
        self.frameStore = frameStore
        self.preferredFPS = preferredFPS
    }

    public final class Coordinator {
        var renderer: MetalVideoRenderer?
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public func makeUIView(context: Context) -> MTKView {
        let device = MTLCreateSystemDefaultDevice()
        let view = MTKView(frame: .zero, device: device)
        view.colorPixelFormat = .bgra8Unorm
        view.clearColor = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1)
        view.framebufferOnly = true
        view.isPaused = false
        view.enableSetNeedsDisplay = false
        view.preferredFramesPerSecond = preferredFPS
        if let renderer = MetalVideoRenderer(frameStore: frameStore, device: device) {
            context.coordinator.renderer = renderer
            view.delegate = renderer
        }
        return view
    }

    public func updateUIView(_ uiView: MTKView, context: Context) {
        let maxFps = uiView.window?.screen.maximumFramesPerSecond ?? preferredFPS
        uiView.preferredFramesPerSecond = min(preferredFPS, max(60, maxFps))
    }
}
#endif
