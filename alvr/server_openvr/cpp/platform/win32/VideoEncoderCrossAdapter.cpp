#include "VideoEncoderCrossAdapter.h"

#include "VideoEncoderAMF.h"
#include "VideoEncoderVPL.h"
#include "alvr_server/Logger.h"
#include "alvr_server/Utils.h"

#include <algorithm>
#include <chrono>
#include <cstring>
#include <dxgi1_2.h>

using Microsoft::WRL::ComPtr;

namespace {
constexpr UINT VENDOR_ID_INTEL = 0x8086;
constexpr UINT VENDOR_ID_AMD = 0x1002;
constexpr UINT VENDOR_ID_MICROSOFT = 0x1414; // WARP / Basic Render Driver

struct PixelLayout {
    UINT bytesPerPixel;
    // Number of rows to copy, as a multiple of the texture height, times 2 (planar YUV 4:2:0
    // formats store the chroma plane right after the luma plane, with half the rows)
    UINT rowsTimesTwo;
};

bool GetPixelLayout(DXGI_FORMAT format, PixelLayout* layout) {
    switch (format) {
    case DXGI_FORMAT_R8G8B8A8_TYPELESS:
    case DXGI_FORMAT_R8G8B8A8_UNORM:
    case DXGI_FORMAT_R8G8B8A8_UNORM_SRGB:
    case DXGI_FORMAT_B8G8R8A8_TYPELESS:
    case DXGI_FORMAT_B8G8R8A8_UNORM:
    case DXGI_FORMAT_B8G8R8A8_UNORM_SRGB:
    case DXGI_FORMAT_B8G8R8X8_UNORM:
    case DXGI_FORMAT_B8G8R8X8_UNORM_SRGB:
    case DXGI_FORMAT_R10G10B10A2_UNORM:
        *layout = { 4, 2 };
        return true;
    case DXGI_FORMAT_R16G16B16A16_FLOAT:
        *layout = { 8, 2 };
        return true;
    case DXGI_FORMAT_NV12:
        *layout = { 1, 3 };
        return true;
    case DXGI_FORMAT_P010:
        *layout = { 2, 3 };
        return true;
    default:
        return false;
    }
}

LUID GetDeviceAdapterLuid(ID3D11Device* device) {
    LUID luid = {};

    ComPtr<IDXGIDevice> dxgiDevice;
    ComPtr<IDXGIAdapter> adapter;
    DXGI_ADAPTER_DESC desc = {};
    if (SUCCEEDED(device->QueryInterface(IID_PPV_ARGS(&dxgiDevice)))
        && SUCCEEDED(dxgiDevice->GetAdapter(&adapter)) && SUCCEEDED(adapter->GetDesc(&desc))) {
        luid = desc.AdapterLuid;
    }

    return luid;
}

std::string Narrow(const std::wstring& wide) {
    std::string result;
    result.reserve(wide.size());
    for (wchar_t c : wide) {
        result.push_back(c < 128 ? static_cast<char>(c) : '?');
    }
    return result;
}
} // namespace

VideoEncoderCrossAdapter::VideoEncoderCrossAdapter(
    std::shared_ptr<CD3DRender> renderD3D, int width, int height
)
    : m_renderD3D(renderD3D)
    , m_width(width)
    , m_height(height) { }

VideoEncoderCrossAdapter::~VideoEncoderCrossAdapter() { }

bool VideoEncoderCrossAdapter::FindEncodeAdapter(
    int* adapterIndex, UINT* vendorId, std::wstring* name
) {
    ComPtr<IDXGIFactory1> factory;
    if (FAILED(CreateDXGIFactory1(IID_PPV_ARGS(&factory)))) {
        return false;
    }

    LUID renderLuid = GetDeviceAdapterLuid(m_renderD3D->GetDevice());

    int bestIndex = -1;
    int bestScore = 0;
    DXGI_ADAPTER_DESC1 bestDesc = {};

    ComPtr<IDXGIAdapter1> adapter;
    for (UINT i = 0; factory->EnumAdapters1(i, &adapter) != DXGI_ERROR_NOT_FOUND; i++) {
        DXGI_ADAPTER_DESC1 desc = {};
        if (FAILED(adapter->GetDesc1(&desc))) {
            continue;
        }

        bool isRenderAdapter = desc.AdapterLuid.LowPart == renderLuid.LowPart
            && desc.AdapterLuid.HighPart == renderLuid.HighPart;
        bool isSoftware
            = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) || desc.VendorId == VENDOR_ID_MICROSOFT;
        if (isRenderAdapter || isSoftware) {
            continue;
        }

        // Only vendors with an encoder implementation in ALVR
        int score = 0;
        if (desc.VendorId == VENDOR_ID_INTEL) {
            score = 2;
        } else if (desc.VendorId == VENDOR_ID_AMD) {
            score = 1;
        }

        if (score > bestScore) {
            bestScore = score;
            bestIndex = static_cast<int>(i);
            bestDesc = desc;
        }
    }

    if (bestIndex < 0) {
        return false;
    }

    *adapterIndex = bestIndex;
    *vendorId = bestDesc.VendorId;
    *name = bestDesc.Description;
    return true;
}

void VideoEncoderCrossAdapter::Initialize() {
    int adapterIndex = -1;
    UINT vendorId = 0;
    std::wstring adapterName;
    if (!FindEncodeAdapter(&adapterIndex, &vendorId, &adapterName)) {
        throw MakeException("CrossAdapter: no secondary Intel/AMD adapter found");
    }

    m_encodeD3D = std::make_shared<CD3DRender>();
    if (!m_encodeD3D->Initialize(static_cast<uint32_t>(adapterIndex))) {
        throw MakeException(
            "CrossAdapter: failed to create a D3D11 device on adapter %d (%s)",
            adapterIndex,
            Narrow(adapterName).c_str()
        );
    }

    Exception innerException;
    bool initialized = false;

    // Try the encoder matching the vendor first, then the other one
    for (int attempt = 0; attempt < 2 && !initialized; attempt++) {
        bool tryVpl = (vendorId == VENDOR_ID_INTEL) == (attempt == 0);
        try {
            if (tryVpl) {
                m_innerEncoder
                    = std::make_shared<VideoEncoderVPL>(m_encodeD3D, m_width, m_height);
            } else {
                m_innerEncoder
                    = std::make_shared<VideoEncoderAMF>(m_encodeD3D, m_width, m_height);
            }
            m_innerEncoder->Initialize();
            initialized = true;
        } catch (Exception e) {
            innerException = e;
            m_innerEncoder.reset();
        }
    }

    if (!initialized) {
        m_encodeD3D->Shutdown();
        m_encodeD3D.reset();
        throw MakeException(
            "CrossAdapter: no hardware encoder on %s: %s",
            Narrow(adapterName).c_str(),
            innerException.what()
        );
    }

    Info(
        "CrossAdapter: rendering on the main GPU, hardware encoding on %s\n",
        Narrow(adapterName).c_str()
    );
}

void VideoEncoderCrossAdapter::Shutdown() {
    if (m_innerEncoder) {
        m_innerEncoder->Shutdown();
        m_innerEncoder.reset();
    }

    m_encodeTexture.Reset();
    m_uploadTexture.Reset();
    m_readbackTexture.Reset();

    if (m_encodeD3D) {
        m_encodeD3D->Shutdown();
        m_encodeD3D.reset();
    }
}

bool VideoEncoderCrossAdapter::EnsureTransferResources(ID3D11Texture2D* source) {
    D3D11_TEXTURE2D_DESC desc = {};
    source->GetDesc(&desc);

    if (m_readbackTexture && desc.Width == m_sourceDesc.Width
        && desc.Height == m_sourceDesc.Height && desc.Format == m_sourceDesc.Format) {
        return true;
    }

    PixelLayout layout;
    if (!GetPixelLayout(desc.Format, &layout)) {
        Error("CrossAdapter: unsupported texture format %d\n", desc.Format);
        return false;
    }

    m_readbackTexture.Reset();
    m_uploadTexture.Reset();
    m_encodeTexture.Reset();

    D3D11_TEXTURE2D_DESC stagingDesc = {};
    stagingDesc.Width = desc.Width;
    stagingDesc.Height = desc.Height;
    stagingDesc.MipLevels = 1;
    stagingDesc.ArraySize = 1;
    stagingDesc.Format = desc.Format;
    stagingDesc.SampleDesc.Count = 1;
    stagingDesc.Usage = D3D11_USAGE_STAGING;

    // Render GPU -> CPU
    stagingDesc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    HRESULT hr = m_renderD3D->GetDevice()->CreateTexture2D(
        &stagingDesc, nullptr, m_readbackTexture.GetAddressOf()
    );
    if (FAILED(hr)) {
        Error("CrossAdapter: failed to create readback texture HR=%p\n", hr);
        return false;
    }

    // CPU -> encode GPU
    stagingDesc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    hr = m_encodeD3D->GetDevice()->CreateTexture2D(
        &stagingDesc, nullptr, m_uploadTexture.GetAddressOf()
    );
    if (FAILED(hr)) {
        Error("CrossAdapter: failed to create upload texture HR=%p\n", hr);
        return false;
    }

    // Encoder input on the encode GPU
    D3D11_TEXTURE2D_DESC encodeDesc = stagingDesc;
    encodeDesc.Usage = D3D11_USAGE_DEFAULT;
    encodeDesc.CPUAccessFlags = 0;
    encodeDesc.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    hr = m_encodeD3D->GetDevice()->CreateTexture2D(
        &encodeDesc, nullptr, m_encodeTexture.GetAddressOf()
    );
    if (FAILED(hr)) {
        // Some drivers do not allow shader resource binding for planar formats
        encodeDesc.BindFlags = 0;
        hr = m_encodeD3D->GetDevice()->CreateTexture2D(
            &encodeDesc, nullptr, m_encodeTexture.GetAddressOf()
        );
    }
    if (FAILED(hr)) {
        Error("CrossAdapter: failed to create encoder input texture HR=%p\n", hr);
        return false;
    }

    m_sourceDesc = desc;
    return true;
}

void VideoEncoderCrossAdapter::NotifySourceConsumed() {
    if (m_sourceConsumedCallback) {
        m_sourceConsumedCallback();
    }
}

void VideoEncoderCrossAdapter::Transmit(
    ID3D11Texture2D* pTexture, uint64_t presentationTime, uint64_t targetTimestampNs, bool insertIDR
) {
    if (!EnsureTransferResources(pTexture)) {
        NotifySourceConsumed();
        return;
    }

    auto renderContext = m_renderD3D->GetContext();
    auto encodeContext = m_encodeD3D->GetContext();

    PixelLayout layout;
    GetPixelLayout(m_sourceDesc.Format, &layout);
    const size_t rowBytes = static_cast<size_t>(m_sourceDesc.Width) * layout.bytesPerPixel;
    const UINT rows = m_sourceDesc.Height * layout.rowsTimesTwo / 2;

    // 1. Queue the GPU copy into the readback texture and release the compositor right away.
    // D3D11 executes the commands of the immediate context in order, so the next frame (which the
    // compositor renders into pTexture) is only drawn after this copy has read it: there is no
    // need to wait for the copy to complete before letting the compositor go on. This takes the
    // PCIe transfer and the CPU copy out of the compositor critical path.
    renderContext->CopyResource(m_readbackTexture.Get(), pTexture);
    renderContext->Flush();
    NotifySourceConsumed();

    // Wait for the copy without blocking inside Map(): with D3D11 multithread protection a
    // blocking Map would hold the device lock and stall the compositor thread while it waits.
    D3D11_MAPPED_SUBRESOURCE source = {};
    HRESULT hr;
    const auto waitStart = std::chrono::steady_clock::now();
    while (true) {
        hr = renderContext->Map(
            m_readbackTexture.Get(), 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, &source
        );
        if (hr != DXGI_ERROR_WAS_STILL_DRAWING) {
            break;
        }

        const auto waited = std::chrono::steady_clock::now() - waitStart;
        if (waited > std::chrono::milliseconds(200)) {
            break;
        } else if (waited < std::chrono::microseconds(500)) {
            SwitchToThread();
        } else {
            Sleep(1);
        }
    }
    if (FAILED(hr) || hr == DXGI_ERROR_WAS_STILL_DRAWING) {
        if (m_framesSkipped++ % 100 == 0) {
            Warn("CrossAdapter: readback Map failed HR=%p, frame skipped\n", hr);
        }
        return;
    }

    D3D11_MAPPED_SUBRESOURCE destination = {};
    hr = encodeContext->Map(m_uploadTexture.Get(), 0, D3D11_MAP_WRITE, 0, &destination);
    if (FAILED(hr)) {
        renderContext->Unmap(m_readbackTexture.Get(), 0);
        if (m_framesSkipped++ % 100 == 0) {
            Warn("CrossAdapter: upload Map failed HR=%p, frame skipped\n", hr);
        }
        return;
    }

    // 2. CPU copy, row by row (row pitches differ between the two drivers)
    const auto* src = static_cast<const uint8_t*>(source.pData);
    auto* dst = static_cast<uint8_t*>(destination.pData);
    const size_t copyBytes = std::min<size_t>(
        rowBytes, std::min<size_t>(source.RowPitch, destination.RowPitch)
    );
    if (source.RowPitch == destination.RowPitch && copyBytes == rowBytes && rows > 0) {
        // Same layout: a single copy (the padding of the last row is not touched)
        std::memcpy(dst, src, static_cast<size_t>(source.RowPitch) * (rows - 1) + rowBytes);
    } else {
        for (UINT row = 0; row < rows; row++) {
            std::memcpy(
                dst + static_cast<size_t>(row) * destination.RowPitch,
                src + static_cast<size_t>(row) * source.RowPitch,
                copyBytes
            );
        }
    }

    encodeContext->Unmap(m_uploadTexture.Get(), 0);
    renderContext->Unmap(m_readbackTexture.Get(), 0);

    // 3. Upload and encode on the other adapter
    encodeContext->CopyResource(m_encodeTexture.Get(), m_uploadTexture.Get());

    m_innerEncoder->Transmit(m_encodeTexture.Get(), presentationTime, targetTimestampNs, insertIDR);
}
