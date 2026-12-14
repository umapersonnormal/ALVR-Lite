#pragma once

// ALVR Lite: cross-adapter hardware encoding.
//
// Some GPUs have no usable hardware video encoder (e.g. GeForce MX150/MX250/MX350: NVENC is
// disabled on these chips). On hybrid laptops the integrated GPU (Intel Quick Sync or AMD VCN)
// usually has one. Without this class ALVR falls back to x264 on the CPU, which is slow (often
// over a frame interval at VR resolutions), puts the encode time in the compositor critical path
// and heats up the laptop.
//
// This encoder:
// 1. Queues a copy of the composed frame into a CPU-readable staging texture on the render GPU
//    and immediately releases the compositor (D3D11 command ordering protects the source texture).
// 2. Waits for the readback off the compositor critical path, without holding the device lock.
// 3. Uploads the frame to a texture on the encode adapter and runs the existing VPL (Intel) or AMF
//    (AMD) encoder there, overlapped with the composition of the next frame.

#include "VideoEncoder.h"
#include "shared/d3drender.h"
#include <d3d11.h>
#include <dxgi.h>
#include <functional>
#include <memory>
#include <string>
#include <wrl.h>

class VideoEncoderCrossAdapter : public VideoEncoder {
public:
    VideoEncoderCrossAdapter(std::shared_ptr<CD3DRender> renderD3D, int width, int height);
    ~VideoEncoderCrossAdapter();

    void Initialize() override;
    void Shutdown() override;

    void Transmit(
        ID3D11Texture2D* pTexture,
        uint64_t presentationTime,
        uint64_t targetTimestampNs,
        bool insertIDR
    ) override;

    // Called on the encoder thread as soon as the source texture on the render GPU is no longer
    // needed for the current frame.
    void SetSourceConsumedCallback(std::function<void()> callback) {
        m_sourceConsumedCallback = std::move(callback);
    }

private:
    bool FindEncodeAdapter(int* adapterIndex, UINT* vendorId, std::wstring* name);
    bool EnsureTransferResources(ID3D11Texture2D* source);
    void NotifySourceConsumed();

    std::shared_ptr<CD3DRender> m_renderD3D;
    std::shared_ptr<CD3DRender> m_encodeD3D;
    std::shared_ptr<VideoEncoder> m_innerEncoder;
    std::function<void()> m_sourceConsumedCallback;

    int m_width;
    int m_height;

    D3D11_TEXTURE2D_DESC m_sourceDesc = {};
    Microsoft::WRL::ComPtr<ID3D11Texture2D> m_readbackTexture; // render GPU, staging (CPU read)
    Microsoft::WRL::ComPtr<ID3D11Texture2D> m_uploadTexture; // encode GPU, staging (CPU write)
    Microsoft::WRL::ComPtr<ID3D11Texture2D> m_encodeTexture; // encode GPU, default usage

    uint64_t m_framesSkipped = 0;
};
