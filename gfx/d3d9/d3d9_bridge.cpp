/* D3D9 guest COM bridge over DXVK native.
 * Adapted from nfsu2-recompiled (https://github.com/codepdbh/nfsu2-recompiled, MIT License,
 * android/app/src/main/cpp/d3d9_bridge.cpp at v0.14.13); game-specific fix-ups removed. */
#include "d3d9_bridge.h"
#include "runtime_log.h"
#include "dxt_shadow.h"
#include "vertex_formats.h"
#include <d3d9.h>
#include <algorithm>
#include <map>
#include <type_traits>
#include <unordered_map>
#include <unordered_set>
#include <cstring>
#include <cmath>
#include <stdexcept>
#ifdef __ANDROID__
#include <android/native_window.h>
#endif
#include <atomic>
#include <chrono>
#include <thread>
#include <cstdlib>

extern "C" IDirect3D9* Direct3DCreate9(UINT sdk);
extern "C" void dxvkAndroidSetWindow(ANativeWindow* window);
extern "C" HWND dxvkAndroidGetWindowHandle();
extern "C" void dxvkAndroidSetRenderSize(uint32_t width,uint32_t height);
void setD3D9RenderSize(unsigned width,unsigned height){dxvkAndroidSetRenderSize(width,height);}
#ifndef __ANDROID__
extern "C" ANativeWindow* dxvkCreateTestWindow();
extern "C" void dxvkDestroyTestWindow(ANativeWindow* window);
#endif
// Guest vtable entries are runtime shim addresses, one per (interface kind, method); see d3d9_glue.cpp.
extern "C" uint32_t acD3D9MethodVA(uint32_t kind,uint32_t method);
extern "C" float ac_d3d9_aspect_ratio = 16.0f / 9.0f;

namespace {
constexpr uint32_t methodBase=0x7e000000;
enum class Kind:uint32_t {D3D9=1,Device=2,Texture=3,Cube=4,Surface=5,VertexBuffer=6,IndexBuffer=7,
    VertexShader=8,PixelShader=9,Declaration=10,StateBlock=11,Query=12,SwapChain=13,VolumeTexture=14,Volume=15};
struct Object {IUnknown* native;Kind kind;uint32_t references=1;CompressedView compressed;uint32_t parent=0;uint32_t children=0;uint32_t lastQuery=1000;};
// AC pools IDirect3DQuery9 occlusion handles across rooms/meshes/crowds. Returning a stale
// cached count on S_FALSE misattributes a previous 0-pixel occlusion result when turning the
// camera, causing buildings/floors/walls/NPCs to flicker or disappear (especially on Mali /
// Immortalis / MediaTek Dimensity GPUs). Pass GetData straight through to DXVK by default;
// AC_SYNC_QUERY=0 restores the legacy async stale-cache mode.
inline bool syncQueryEnabled(){static int on=-1;if(on<0){const char* e=std::getenv("AC_SYNC_QUERY");on=!(e&&*e=='0');}return on!=0;}
std::unordered_map<uint32_t,Object> objects;
// Each guest COM object is a 16-byte allocation: [0]=vtable, [4]=magic, [8]=Object*.
// Direct pointer lookup avoids hashing/collisions on every SetTexture/SetShader/Draw.
// std::unordered_map guarantees element pointer stability across inserts and rehashes;
// retireGuestObject clears the magic word before freeing.
constexpr uint32_t kObjMagic=0xAC0D3D91u;
uint32_t fastDevAddr=0;
IDirect3DDevice9* fastDev=nullptr;
void* guestBase;
uint32_t (*allocateGuest)(uint32_t);
void (*freeGuest)(uint32_t);
bool deviceResetPending=false;
struct BoundStream0 {
    uint32_t vbAddr = 0;
    uint32_t offset = 0;
    uint32_t stride = 0;
} g_stream0;
uint32_t g_boundIB = 0;
std::unordered_set<IDirect3DBaseTexture9*> g_blurOrDepthTextures;
bool g_has3DThisFrame = false;
uint32_t g_frameCounter = 1;
inline void clearObjCache(){fastDevAddr=0;fastDev=nullptr;}
static inline __attribute__((always_inline)) Object* findObject(uint32_t address){
    if(__builtin_expect(!address,0))return nullptr;
    auto* p=static_cast<uint8_t*>(guestBase)+address;
    uint32_t magic;std::memcpy(&magic,p+4,4);
    if(__builtin_expect(magic==kObjMagic,1)){
        Object* obj;std::memcpy(&obj,p+8,8);
        return obj;
    }
    auto found=objects.find(address);return found==objects.end()?nullptr:&found->second;
}
std::map<IUnknown*,uint32_t> addresses;
// Dynamic vertex/index buffers (AC_VB_SHADOW, default on): a persistent guest copy per buffer and a
// host mirror of what was last written to the native buffer. A lock hands out the guest copy without
// allocating or copying; the unlock writes back only the 64-byte chunks that changed (or that are
// unknown since a DISCARD). The game streams UI and particles through a 32 KB ring locked
// NOOVERWRITE "from the current offset to the end", which used to copy the whole tail in and out.
struct BufferShadow{uint32_t guest=0,size=0;std::vector<uint8_t> mirror;std::vector<uint64_t> valid;};  // valid: 1 bit per 64 B, 1 word per 4 KB
std::unordered_map<uint32_t,BufferShadow> bufferShadows;
struct LockStats{uint64_t ns=0,bytesIn=0,bytesOut=0;uint32_t locks=0,shadowLocks=0;}lockStats;
extern "C" void acBridgeLockStats(uint64_t* ns,uint64_t* bytesIn,uint64_t* bytesOut,uint32_t* locks,uint32_t* shadowLocks){
    *ns=lockStats.ns;*bytesIn=lockStats.bytesIn;*bytesOut=lockStats.bytesOut;*locks=lockStats.locks;*shadowLocks=lockStats.shadowLocks;lockStats=LockStats{};
}
bool bufferShadowEnabled(){static int on=-1;if(on<0){const char* e=std::getenv("AC_VB_SHADOW");on=!(e&&*e=='0');}return on;}
std::atomic<ANativeWindow*> hostWindow{nullptr};
std::atomic<bool> surfaceRequested{false},surfaceAvailable{false};
void* pointer(uint32_t address){return address?static_cast<uint8_t*>(guestBase)+address:nullptr;}
void write(uint32_t address,uint32_t value){if(!address)throw std::runtime_error("Null D3D9 output");std::memcpy(pointer(address),&value,4);}
uint32_t wrap(IUnknown* native,Kind kind){
    if(!native)return 0;auto previous=addresses.find(native);if(previous!=addresses.end()){++objects.at(previous->second).references;return previous->second;}
    static constexpr uint32_t sizes[]={0,17,119,22,22,17,14,14,5,5,5,6,8,10,22,11};
    uint32_t count=sizes[static_cast<uint32_t>(kind)];
    uint32_t table=allocateGuest(count*4),object=allocateGuest(16);
    for(uint32_t i=0;i<count;++i)write(table+i*4,acD3D9MethodVA(static_cast<uint32_t>(kind),i));
    write(object,table);
    auto [it,inserted]=objects.emplace(object,Object{native,kind});
    Object* ptr=&it->second;
    uint8_t* op=static_cast<uint8_t*>(guestBase)+object;
    std::memcpy(op+4,&kObjMagic,4);std::memcpy(op+8,&ptr,8);
    addresses.emplace(native,object);return object;
}
// The guest handle's kind decides the interface: D3D9 interfaces form single
// inheritance chains from IUnknown, so once the kind matches, static_cast is
// exact. dynamic_cast on every SetTexture/SetStreamSource cost ~3% of a race.
template<class T>bool kindMatches(Kind kind){
    if constexpr(std::is_same_v<T,IDirect3DSurface9>)return kind==Kind::Surface;
    else if constexpr(std::is_same_v<T,IDirect3DBaseTexture9>)return kind==Kind::Texture||kind==Kind::Cube||kind==Kind::VolumeTexture;
    else if constexpr(std::is_same_v<T,IDirect3DTexture9>)return kind==Kind::Texture;
    else if constexpr(std::is_same_v<T,IDirect3DCubeTexture9>)return kind==Kind::Cube;
    else if constexpr(std::is_same_v<T,IDirect3DVertexBuffer9>)return kind==Kind::VertexBuffer;
    else if constexpr(std::is_same_v<T,IDirect3DIndexBuffer9>)return kind==Kind::IndexBuffer;
    else if constexpr(std::is_same_v<T,IDirect3DVertexShader9>)return kind==Kind::VertexShader;
    else if constexpr(std::is_same_v<T,IDirect3DPixelShader9>)return kind==Kind::PixelShader;
    else if constexpr(std::is_same_v<T,IDirect3DVertexDeclaration9>)return kind==Kind::Declaration;
    else return false;
}
template<class T>T* nativeObject(uint32_t address){
    if(!address)return nullptr;Object* entry=findObject(address);if(!entry)throw std::runtime_error("Invalid D3D9 resource handle");
    if(kindMatches<T>(entry->kind))return static_cast<T*>(entry->native);
    auto native=dynamic_cast<T*>(entry->native);if(!native)throw std::runtime_error("D3D9 resource interface mismatch");return native;
}
uint32_t wrapTexture(IDirect3DBaseTexture9* texture){if(!texture)return 0;switch(texture->GetType()){case D3DRTYPE_TEXTURE:return wrap(texture,Kind::Texture);case D3DRTYPE_CUBETEXTURE:return wrap(texture,Kind::Cube);case D3DRTYPE_VOLUMETEXTURE:return wrap(texture,Kind::VolumeTexture);default:throw std::runtime_error("Unknown D3D9 base texture type");}}
void retireGuestObject(uint32_t address){
    if(address==fastDevAddr)clearObjCache();
    if(address==g_stream0.vbAddr)g_stream0={};
    if(address==g_boundIB)g_boundIB=0;
    auto found=objects.find(address);if(found==objects.end())return;
    g_blurOrDepthTextures.erase(static_cast<IDirect3DBaseTexture9*>(found->second.native));
    uint8_t* op=static_cast<uint8_t*>(guestBase)+address;
    uint32_t table,zero=0;std::memcpy(&table,op,4);std::memcpy(op+4,&zero,4);
    auto shadow=bufferShadows.find(address);if(shadow!=bufferShadows.end()){freeGuest(shadow->second.guest);bufferShadows.erase(shadow);}
    freeGuest(table);freeGuest(address);addresses.erase(found->second.native);objects.erase(found);
}
void attachTextureSurface(uint32_t texture,uint32_t surface){
    if(!surface)return;
    auto& child=objects.at(surface);
    if(!child.parent){child.parent=texture;++objects.at(texture).children;}
    else if(child.parent!=texture)throw std::runtime_error("D3D9 subresource changed parent");
}
void retainInitialDepthDescriptor(uint32_t,uint32_t){}   // NFSU2-specific ownership fix-up; not used here
float floatValue(uint32_t bits){float value;std::memcpy(&value,&bits,4);return value;}
uint32_t floatBits(float value){uint32_t bits;std::memcpy(&bits,&value,4);return bits;}
CompressedView compressionView(uint32_t address){auto found=objects.find(address);return found==objects.end()?CompressedView{}:found->second.compressed;}
// DXVK lets the CPU run at most BackBufferCount+1 frames ahead of the GPU.
// Fewer back buffers (the game's request is logged) serialise a CPU-heavy frame
// with its GPU work (Present waited 7-10 ms with the GPU 67% busy). Two
// back buffers allow DXVK's default latency of 3; the game only ever reads
// back buffer 0, so the extra buffers are invisible to it.
// Launcher "Sincronía CPU/GPU": 2 (default) or 1 for the lowest input latency.
std::atomic<uint32_t> configuredBackBuffers{2};
// Launcher "Texturas comprimidas: convertir en CPU": DXT decoded to RGBA8 even when the
// driver reports BC support, for drivers whose BC sampling is broken.
std::atomic<bool> forceCpuTextures{false};
uint32_t hostBackBufferCount(uint32_t requested){
    uint32_t count=std::max(requested,configuredBackBuffers.load());
    static bool logged=false;
    if(!logged){logged=true;NFS_RUNTIME_LOG(ANDROID_LOG_INFO,"D3D9","D3D9 game back buffers %u -> host %u",requested,count);}
    return count;
}
// AC_VSYNC=1 (the app sets it when the frame rate equals the display refresh, 60 fps at 60 Hz):
// Full-screen passes arrive as 4-vertex triangle strips (DrawPrimitiveUP). On the Adreno 830 the second
// triangle of such a quad sometimes read other data in 2 of 3 tiles for one frame ("checkerboard
// flicker", port/RECOMP_STATUS.md). A strip whose 4 vertices form a parallelogram of plain floats
// (v3 = v1 + v2 - v0 for every component, equal w) is drawn as one triangle covering the same area:
// v0, v0 + 2(v1 - v0), v0 + 2(v2 - v0). Every attribute interpolates linearly, so the covered pixels
// get the same values. AC_UP_TRI=0 turns this off.
bool drawQuadAsTriangle(IDirect3DDevice9* device,uint32_t type,uint32_t prims,const void* data,uint32_t stride){
    static int on=-1;if(on<0){const char* e=std::getenv("AC_UP_TRI");on=!(e&&*e=='0');}
    if(!on||type!=D3DPT_TRIANGLESTRIP||prims!=2||!data||stride<16||stride>128||stride%4)return false;
    const uint32_t words=stride/4;float v[4][32];std::memcpy(v,data,4u*stride);  // rows of `words` floats
    auto f=[&](int i,uint32_t k)->float&{return reinterpret_cast<float*>(v)[i*words+k];};
    for(uint32_t k=0;k<words;++k){
        for(int i=0;i<4;++i)if(!std::isfinite(f(i,k))||std::fabs(f(i,k))>1e6f)return false;
        float expect=f(1,k)+f(2,k)-f(0,k),scale=std::fmax(1.0f,std::fabs(expect));
        if(std::fabs(f(3,k)-expect)>1e-4f*scale)return false;
    }
    if(f(0,3)!=f(1,3)||f(0,3)!=f(2,3)||f(0,3)!=f(3,3))return false;   // homogeneous w must be constant
    float minX=std::fmin(std::fmin(f(0,0),f(1,0)),std::fmin(f(2,0),f(3,0)));
    float maxX=std::fmax(std::fmax(f(0,0),f(1,0)),std::fmax(f(2,0),f(3,0)));
    float minY=std::fmin(std::fmin(f(0,1),f(1,1)),std::fmin(f(2,1),f(3,1)));
    float maxY=std::fmax(std::fmax(f(0,1),f(1,1)),std::fmax(f(2,1),f(3,1)));
    // Only replace axis-aligned quads that cover the entire current viewport so the viewport
    // clips the oversized triangle to the exact quad bounds. Sub-rect quads (e.g. AC1's 16:9
    // letterbox inside a 16:10 display) would otherwise spill past the bottom/right edge with
    // clamped UVs and a diagonal corner cutout.
    const float epsX=std::fmax(1e-3f,(maxX-minX)*1e-3f),epsY=std::fmax(1e-3f,(maxY-minY)*1e-3f);
    for(int i=0;i<4;++i){
        const bool onX=(std::fabs(f(i,0)-minX)<=epsX)||(std::fabs(f(i,0)-maxX)<=epsX);
        const bool onY=(std::fabs(f(i,1)-minY)<=epsY)||(std::fabs(f(i,1)-maxY)<=epsY);
        if(!onX||!onY)return false;
    }
    D3DVIEWPORT9 vp{};
    if(FAILED(device->GetViewport(&vp))||vp.Width<16||vp.Height<16)return false;
    const bool fullNdc=(minX>=-1.05f&&minX<=-0.999f&&maxX>=0.999f&&maxX<=1.05f
                      &&minY>=-1.05f&&minY<=-0.999f&&maxY>=0.999f&&maxY<=1.05f);
    const bool fullPixel=(minX<=float(vp.X)+1.0f&&maxX>=float(vp.X+vp.Width)-1.0f
                        &&minY<=float(vp.Y)+1.0f&&maxY>=float(vp.Y+vp.Height)-1.0f);
    if(!fullNdc&&!fullPixel)return false;
    float tri[3][32];
    for(uint32_t k=0;k<words;++k){float a=f(0,k),b=f(1,k),c=f(2,k);tri[0][k]=a;tri[1][k]=a+2.0f*(b-a);tri[2][k]=a+2.0f*(c-a);}
    float packed[3*32];for(int i=0;i<3;++i)std::memcpy(packed+i*words,tri[i],4u*words);
    return SUCCEEDED(device->DrawPrimitiveUP(D3DPT_TRIANGLELIST,1,packed,stride));
}

inline void adjustUltrawideRTSize(uint32_t& w, uint32_t& h, uint32_t nw, uint32_t nh) {
    if (ac_d3d9_aspect_ratio <= 1.78f || nw == 0 || nh == 0)
        return;

    uint32_t expFull = (nh * 16u + 4u) / 9u;
    if (h == nh && std::abs(int(w) - int(expFull)) <= 16)
        w = nw;
}

void getNativeScreenSize(uint32_t& outW, uint32_t& outH) {
    outW = 1280; outH = 720;
#ifdef __ANDROID__
    if (ANativeWindow* w = hostWindow.load()) {
        int32_t nw = ANativeWindow_getWidth(w);
        int32_t nh = ANativeWindow_getHeight(w);
        if (nw > 0 && nh > 0) {
            if (nw < nh) std::swap(nw, nh);
            outW = static_cast<uint32_t>(nw);
            outH = static_cast<uint32_t>(nh);
        }
    }
#endif
    if (outH > 0) ac_d3d9_aspect_ratio = static_cast<float>(outW) / static_cast<float>(outH);
}

// Detects and skips 2D pillarbox masking quads drawn at the left/right screen edges
bool skipPillarboxDraw(IDirect3DDevice9* device, uint32_t type, uint32_t prims, const void* data, uint32_t stride) {
    if (ac_d3d9_aspect_ratio <= 1.78f || !data || stride < 8 || stride > 128 || stride % 4) return false;
    uint32_t vertCount = 0;
    if ((type == D3DPT_TRIANGLESTRIP || type == D3DPT_TRIANGLEFAN) && prims == 2) vertCount = 4;
    else if (type == D3DPT_TRIANGLELIST && prims == 2) vertCount = 6;
    else return false;

    uint32_t nw = 0, nh = 0;
    getNativeScreenSize(nw, nh);
    if (nw == 0 || nh == 0) return false;
    float screenW = float(nw), screenH = float(nh);

    float minX = 1e9f, maxX = -1e9f, minY = 1e9f, maxY = -1e9f;
    const uint8_t* bytes = static_cast<const uint8_t*>(data);
    for (uint32_t i = 0; i < vertCount; ++i) {
        const float* pos = reinterpret_cast<const float*>(bytes + i * stride);
        float x = pos[0], y = pos[1];
        if (!std::isfinite(x) || !std::isfinite(y)) return false;
        minX = std::fmin(minX, x); maxX = std::fmax(maxX, x);
        minY = std::fmin(minY, y); maxY = std::fmax(maxY, y);
    }

    float quadW = maxX - minX;
    float quadH = maxY - minY;

    // Case A: Pixel-space coordinates (0..screenW, 0..screenH) OR virtual 1280x720 coordinates
    bool isPixelSideBar = (quadH >= screenH - 4.0f && quadW > 1.0f && quadW <= screenW * 0.35f &&
                           (minX <= 2.0f || maxX >= screenW - 2.0f));
    bool is720pSideBar  = (std::fabs(screenH - 720.0f) > 1.0f && quadH >= 716.0f && quadW > 1.0f && quadW <= 1280.0f * 0.35f &&
                           (minX <= 2.0f || maxX >= 1278.0f));

    // Case B: Normalized clip-space coordinates (-1..1) used by Scimitar's 2D UI vertex shader
    bool isClipSideBar  = (minY <= -0.98f && maxY >= 0.98f && quadW > 0.01f && quadW <= 0.70f &&
                           (minX <= -0.98f || maxX >= 0.98f));

    if (!isPixelSideBar && !is720pSideBar && !isClipSideBar) return false;

    DWORD zEnable = 1;
    device->GetRenderState(D3DRS_ZENABLE, &zEnable);
    return zEnable == FALSE;
}

// AC_FRAME_CHECK=1 (diagnostic): before every Present the back buffer is point-sampled to 48x27 on
// the GPU and read back three frames later; logged per frame: mean luma of the lower-right and the
// upper-left triangle and how much each changed against the previous frame ("FCHK n lr ul dlr dul").
extern "C" int acBridgeLog(int priority,const char* tag,const char* format,...);
void frameCheck(IDirect3DDevice9* device){
    static int on=-1;if(on<0){const char* e=std::getenv("AC_FRAME_CHECK");on=e&&*e=='1';}
    if(!on)return;
    constexpr UINT W=48,H=27;static IDirect3DSurface9* small=nullptr;static IDirect3DSurface9* sys[4]={};static uint32_t n=0;
    static uint8_t prev[W*H];static bool havePrev=false;
    if(!small){
        if(FAILED(device->CreateRenderTarget(W,H,D3DFMT_X8R8G8B8,D3DMULTISAMPLE_NONE,0,FALSE,&small,nullptr))){on=0;return;}
        for(auto& s:sys)if(FAILED(device->CreateOffscreenPlainSurface(W,H,D3DFMT_X8R8G8B8,D3DPOOL_SYSTEMMEM,&s,nullptr))){on=0;return;}
    }
    IDirect3DSurface9* bb=nullptr;if(FAILED(device->GetBackBuffer(0,0,D3DBACKBUFFER_TYPE_MONO,&bb)))return;
    device->StretchRect(bb,nullptr,small,nullptr,D3DTEXF_POINT);bb->Release();
    device->GetRenderTargetData(small,sys[n%4]);
    if(n>=3){
        IDirect3DSurface9* s=sys[(n-3)%4];D3DLOCKED_RECT lr{};
        if(SUCCEEDED(s->LockRect(&lr,nullptr,D3DLOCK_READONLY))){
            uint8_t cur[W*H];uint32_t sum[2]={},cnt[2]={},dif[2]={};
            for(UINT y=0;y<H;++y)for(UINT x=0;x<W;++x){
                uint32_t px;std::memcpy(&px,static_cast<const uint8_t*>(lr.pBits)+y*lr.Pitch+4*x,4);
                uint8_t l=uint8_t(((px>>16&255)*2+(px>>8&255)*5+(px&255))/8);cur[y*W+x]=l;
                int t=x*H+y*W>W*H?0:1;sum[t]+=l;cnt[t]++;if(havePrev)dif[t]+=uint32_t(std::abs(int(l)-int(prev[y*W+x])));
            }
            s->UnlockRect();std::memcpy(prev,cur,sizeof prev);havePrev=true;
            acBridgeLog(4,"FCHK","%u %u %u %u %u",n-3,sum[0]/cnt[0],sum[1]/cnt[1],dif[0]*10/cnt[0],dif[1]*10/cnt[1]);
        }
    }
    ++n;
}

IDirect3DPixelShader9* g_enhancePS = nullptr;
IDirect3DTexture9* g_enhanceTex = nullptr;
IDirect3DSurface9* g_enhanceSurf = nullptr;
UINT g_enhanceW = 0, g_enhanceH = 0;

void releasePostEnhance() {
    if (g_enhanceSurf) { g_enhanceSurf->Release(); g_enhanceSurf = nullptr; }
    if (g_enhanceTex)  { g_enhanceTex->Release();  g_enhanceTex = nullptr; }
    if (g_enhancePS)   { g_enhancePS->Release();   g_enhancePS = nullptr; }
    g_enhanceW = g_enhanceH = 0;
}

bool enhanceEnabled() {
    static int on = -1;
    if (on < 0) {
        const char* e = std::getenv("AC_ENHANCE");
        on = (e && *e == '1') ? 1 : 0;
    }
    return on != 0;
}

// Fast 1-tap D3D9 ps_2_0 shader (minimal bandwidth on mobile GPUs):
//   - Subtle dark-moody filmic S-curve without crushing shadows
//   - Cool-shadow / warm-highlight split tone
//   - Rich selective vibrance (no vignette)
void applyPostEnhance(IDirect3DDevice9* device) {
    if (!enhanceEnabled() || !device) return;

    IDirect3DSurface9* bb = nullptr;
    if (FAILED(device->GetBackBuffer(0, 0, D3DBACKBUFFER_TYPE_MONO, &bb)) || !bb)
        return;

    D3DSURFACE_DESC desc{};
    if (FAILED(bb->GetDesc(&desc)) || desc.Width < 64 || desc.Height < 64) {
        bb->Release();
        return;
    }

    if (!g_enhanceTex || g_enhanceW != desc.Width || g_enhanceH != desc.Height) {
        releasePostEnhance();
        if (FAILED(device->CreateTexture(desc.Width, desc.Height, 1, D3DUSAGE_RENDERTARGET,
                                         desc.Format, D3DPOOL_DEFAULT, &g_enhanceTex, nullptr)) || !g_enhanceTex) {
            bb->Release();
            return;
        }
        if (FAILED(g_enhanceTex->GetSurfaceLevel(0, &g_enhanceSurf)) || !g_enhanceSurf) {
            releasePostEnhance();
            bb->Release();
            return;
        }
        g_enhanceW = desc.Width;
        g_enhanceH = desc.Height;
    }

    if (!g_enhancePS) {
        // 1-tap ps_2_0: single texture fetch + moody contrast + split tone + vibrance
        static constexpr DWORD kEnhancePs20[] = {
            0xFFFF0200,                                                             // ps_2_0
            0x05000051, 0xA00F0005, 0x3E99999A, 0x3F170A3D, 0x3DE147AE, 0x00000000, // def c5, 0.30, 0.59, 0.11, 0.0 (luma)
            0x05000051, 0xA00F0007, 0x3F7851EC, 0x3F8147AE, 0x3F851EB8, 0x00000000, // def c7, 0.97, 1.01, 1.04, 0.0 (subtle cool shadow)
            0x05000051, 0xA00F0008, 0x3F851EB8, 0x3F8147AE, 0x3F770A3D, 0x00000000, // def c8, 1.04, 1.01, 0.965, 0.0 (subtle warm highlight)
            0x0200001F, 0x80000000, 0x90030000,                                     // dcl t0.xy
            0x0200001F, 0x90000000, 0xA00F0800,                                     // dcl_2d s0

            // Single texture sample (1 tap instead of 5)
            0x03000042, 0x800F0000, 0xB0E40000, 0xA0E40800,                         // texld r0, t0, s0

            // Luma r2.x = dot(r0.rgb, c5)
            0x03000008, 0x80010002, 0x80E40000, 0xA0E40005,                         // dp3 r2.x, r0, c5

            // Gentle dark-moody contrast curve: r0 = saturate(r0 * (r0 * c1.y + c1.x))
            0x04000004, 0x80070003, 0x80E40000, 0xA0550001, 0xA0000001,             // mad r3.xyz, r0, c1.y, c1.x
            0x03000005, 0x80170000, 0x80E40000, 0x80E40003,                         // mul_sat r0.xyz, r0, r3

            // Subtle cool-shadow / warm-highlight split tone
            0x03000003, 0x80070003, 0xA0E40008, 0xA0E40007,                         // sub r3.xyz, c8, c7
            0x04000004, 0x80070003, 0x80000002, 0x80E40003, 0xA0E40007,             // mad r3.xyz, r2.x, r3, c7
            0x03000005, 0x80170000, 0x80E40000, 0x80E40003,                         // mul_sat r0.xyz, r0, r3

            // Rich selective vibrance without blowing out highlights
            0x03000008, 0x80010002, 0x80E40000, 0xA0E40005,                         // dp3 r2.x, r0, c5
            0x03000003, 0x80070003, 0x80E40000, 0x80000002,                         // sub r3.xyz, r0, r2.x
            0x04000004, 0x80170000, 0x80E40003, 0xA0AA0001, 0x80E40000,             // mad_sat r0.xyz, r3, c1.z, r0

            0x02000001, 0x800F0800, 0x80E40000,                                     // mov oC0, r0
            0x0000FFFF                                                              // end
        };
        if (FAILED(device->CreatePixelShader(kEnhancePs20, &g_enhancePS))) {
            bb->Release();
            return;
        }
    }

    if (FAILED(device->StretchRect(bb, nullptr, g_enhanceSurf, nullptr, D3DTEXF_POINT))) {
        bb->Release();
        return;
    }

    IDirect3DStateBlock9* sb = nullptr;
    device->CreateStateBlock(D3DSBT_ALL, &sb);

    device->SetRenderTarget(0, bb);
    device->SetDepthStencilSurface(nullptr);
    device->SetRenderState(D3DRS_ZENABLE, FALSE);
    device->SetRenderState(D3DRS_ZWRITEENABLE, FALSE);
    device->SetRenderState(D3DRS_ALPHABLENDENABLE, FALSE);
    device->SetRenderState(D3DRS_ALPHATESTENABLE, FALSE);
    device->SetRenderState(D3DRS_SCISSORTESTENABLE, FALSE);
    device->SetRenderState(D3DRS_CULLMODE, D3DCULL_NONE);
    device->SetRenderState(D3DRS_FOGENABLE, FALSE);
    device->SetRenderState(D3DRS_SRGBWRITEENABLE, FALSE);

    device->SetVertexShader(nullptr);
    device->SetPixelShader(g_enhancePS);
    device->SetTexture(0, g_enhanceTex);
    device->SetSamplerState(0, D3DSAMP_MAGFILTER, D3DTEXF_POINT);
    device->SetSamplerState(0, D3DSAMP_MINFILTER, D3DTEXF_POINT);
    device->SetSamplerState(0, D3DSAMP_ADDRESSU, D3DTADDRESS_CLAMP);
    device->SetSamplerState(0, D3DSAMP_ADDRESSV, D3DTADDRESS_CLAMP);
    device->SetFVF(D3DFVF_XYZRHW | D3DFVF_TEX1);

    // Light, balanced dark/moody vibrant preset (zero vignette):
    // c1.x = shadowBase (0.94 -> only ~6% darker in deep shadows instead of 16%)
    // c1.y = contrastLift (0.14 -> brings highlights back up to 1.08x so midtones stay clear)
    // c1.z = vibranceBoost (0.24 -> rich colors without neon clipping)
    const float c1[4] = { 0.94f, 0.14f, 0.24f, 0.0f };
    device->SetPixelShaderConstantF(1, c1, 1);

    const float w = float(desc.Width);
    const float h = float(desc.Height);
    const float quad[4][6] = {
        { -0.5f,     -0.5f,     0.0f, 1.0f, 0.0f, 0.0f },
        { w - 0.5f,  -0.5f,     0.0f, 1.0f, 1.0f, 0.0f },
        { -0.5f,     h - 0.5f,  0.0f, 1.0f, 0.0f, 1.0f },
        { w - 0.5f,  h - 0.5f,  0.0f, 1.0f, 1.0f, 1.0f },
    };
    device->DrawPrimitiveUP(D3DPT_TRIANGLESTRIP, 2, quad, sizeof(quad[0]));

    if (sb) {
        sb->Apply();
        sb->Release();
    }
    bb->Release();
}

// FIFO presentation paces frames to the display evenly; otherwise IMMEDIATE/MAILBOX and the glue's
// frame limiter.
UINT hostPresentInterval(){static int v=-1;if(v<0){const char* e=std::getenv("AC_VSYNC");v=e&&*e=='1';}return v?D3DPRESENT_INTERVAL_ONE:D3DPRESENT_INTERVAL_IMMEDIATE;}

int getSgsrMode() {
    const char* e = std::getenv("AC_HALF_RES");
    if (!e || std::strcmp(e, "0") == 0) return 0; // 100% Native
    if (std::strcmp(e, "50s") == 0 || std::strcmp(e, "1") == 0) return 1; // 50% SGSR
    return 2; // 100% SGSR ("100s")
}

int getConfiguredMsaaSamples() {
    const char* m = std::getenv("AC_MSAA");
    if (m) {
        int val = std::atoi(m);
        if (val == 2 || val == 4 || val == 8) return val;
        return 0; // "0" = Off
    }
    return 0;
}

void applySgsrMsaa4x(IDirect3D9* d3d, UINT adapter, D3DPRESENT_PARAMETERS& pp) {
    int requested = getConfiguredMsaaSamples();
    if (requested <= 0 || pp.MultiSampleType != D3DMULTISAMPLE_NONE)
        return;

    D3DFORMAT fmt = (pp.BackBufferFormat == D3DFMT_UNKNOWN) ? D3DFMT_X8R8G8B8 : pp.BackBufferFormat;
    // Step down gracefully if the GPU/driver does not advertise 8x or 4x
    const int candidates[] = { 8, 4, 2 };
    for (int samples : candidates) {
        if (samples > requested) continue;
        D3DMULTISAMPLE_TYPE msType = static_cast<D3DMULTISAMPLE_TYPE>(samples);
        if (d3d && SUCCEEDED(d3d->CheckDeviceMultiSampleType(
                adapter, D3DDEVTYPE_HAL, fmt, pp.Windowed, msType, nullptr))) {
            pp.MultiSampleType = msType;
            pp.MultiSampleQuality = 0;
            pp.SwapEffect = D3DSWAPEFFECT_DISCARD;
            return;
        }
    }
}


D3DPRESENT_PARAMETERS presentation(uint32_t address){
    auto p=static_cast<const uint32_t*>(pointer(address));if(!p)throw std::runtime_error("Null D3D9 presentation parameters");
    uint32_t nw=0,nh=0;getNativeScreenSize(nw,nh);
    D3DPRESENT_PARAMETERS result{};result.BackBufferWidth=nw;result.BackBufferHeight=nh;result.BackBufferFormat=static_cast<D3DFORMAT>(p[2]);result.BackBufferCount=hostBackBufferCount(p[3]);
    result.MultiSampleType=static_cast<D3DMULTISAMPLE_TYPE>(p[4]);result.MultiSampleQuality=p[5];result.SwapEffect=static_cast<D3DSWAPEFFECT>(p[6]);result.hDeviceWindow=dxvkAndroidGetWindowHandle();
    result.Windowed=p[8];result.EnableAutoDepthStencil=p[9];result.AutoDepthStencilFormat=static_cast<D3DFORMAT>(p[10]);result.Flags=p[11];result.FullScreen_RefreshRateInHz=p[12];result.PresentationInterval=hostPresentInterval();return result;
}
#include "d3d9_locks.inc"
bool compressedFormat(D3DFORMAT format){return format>=D3DFMT_DXT1&&format<=D3DFMT_DXT5;}
D3DFORMAT nativeTextureFormat(IDirect3DDevice9* device,D3DFORMAT format,DWORD usage,D3DRESOURCETYPE type){
    if(!compressedFormat(format)||(usage&(D3DUSAGE_RENDERTARGET|D3DUSAGE_DEPTHSTENCIL)))return format;
    if(forceCpuTextures.load())return D3DFMT_A8B8G8R8;
    IDirect3D9* d3d=nullptr;D3DDEVICE_CREATION_PARAMETERS parameters{};D3DDISPLAYMODE mode{};
    if(FAILED(device->GetDirect3D(&d3d)))return format;
    device->GetCreationParameters(&parameters);d3d->GetAdapterDisplayMode(parameters.AdapterOrdinal,&mode);
    HRESULT supported=d3d->CheckDeviceFormat(parameters.AdapterOrdinal,parameters.DeviceType,mode.Format,usage,type,format);d3d->Release();
    return SUCCEEDED(supported)?format:D3DFMT_A8B8G8R8;
}
void describeOriginal(uint32_t address,D3DSURFACE_DESC* desc){auto view=compressionView(address);if(view.texture&&desc)desc->Format=static_cast<D3DFORMAT>(view.texture->format);}
}
void setD3D9Compatibility(bool cpuTextures,unsigned backBuffers){
    forceCpuTextures=cpuTextures;configuredBackBuffers=backBuffers<1?1u:backBuffers>3?3u:backBuffers;
}
void configureD3D9Bridge(void* base,uint32_t (*allocator)(uint32_t),void (*deallocator)(uint32_t)){
    guestBase=base;allocateGuest=allocator;freeGuest=deallocator;
#ifdef __ANDROID__
    // android_main provides a writable private cache before creating DXVK.
    // Other bring-up callers can still run without a writable working directory.
    if(!std::getenv("DXVK_STATE_CACHE_PATH"))setenv("DXVK_STATE_CACHE","0",1);
    setenv("DXVK_LOG_PATH","none",1);
#endif
#ifndef __ANDROID__
    if(std::getenv("NFS_D3D9_TEST_DISPLAY")){auto window=dxvkCreateTestWindow();if(!window)throw std::runtime_error("Xlib test display unavailable");setD3D9HostWindow(window);acknowledgeD3D9Surface(true);}
#endif
}
void shutdownD3D9Bridge(){
    releasePostEnhance();
    for(auto& lock:resourceLocks)freeGuest(lock.second.guest);resourceLocks.clear();
    for(uint32_t kind=15;kind;--kind)for(auto it=objects.begin();it!=objects.end();){
        if(static_cast<uint32_t>(it->second.kind)!=kind){++it;continue;}
        auto object=it->second;for(uint32_t n=0;n<object.references;++n)object.native->Release();
        clearObjCache();
        uint32_t table;std::memcpy(&table,pointer(it->first),4);freeGuest(table);freeGuest(it->first);addresses.erase(object.native);it=objects.erase(it);
    }
    surfaceRequested=false;surfaceAvailable=false;
#ifndef __ANDROID__
    if(std::getenv("NFS_D3D9_TEST_DISPLAY")){auto window=hostWindow.load();setD3D9HostWindow(nullptr);dxvkDestroyTestWindow(window);}
#endif
}
void setD3D9HostWindow(ANativeWindow* window){hostWindow=window;dxvkAndroidSetWindow(window);}
bool d3d9RequestsSurface(){return surfaceRequested;}
void acknowledgeD3D9Surface(bool available){surfaceAvailable=available;}
uint32_t createGuestD3D9(uint32_t sdk){
    auto native=Direct3DCreate9(sdk);
    NFS_RUNTIME_LOG(ANDROID_LOG_INFO,"D3D9","DXVK native Direct3DCreate9 sdk=%u",sdk);
    return wrap(native,Kind::D3D9);
}
// Logs each vertex declaration type the first time the game uses it, flagging the
// ones this GPU cannot fetch (see vertex_formats.h): the evidence for stretched geometry.
void noteVertexDeclaration(const D3DVERTEXELEMENT9* elements){
    static bool seen[32]{};
    for(unsigned i=0;elements&&i<64&&elements[i].Stream!=0xff;++i){
        unsigned type=elements[i].Type;
        if(type>=32||seen[type])continue;
        seen[type]=true;
        const char* name="?";for(auto& entry:kD3DVertexFormats)if(entry.type==type)name=entry.name;
        NFS_RUNTIME_LOG(ANDROID_LOG_INFO,"D3D9","D3D9 game vertex type %s (usage %u)",name,unsigned(elements[i].Usage));
    }
}
// Set when DXVK could not rebuild the swap chain in Reset. DXVK's TestCooperativeLevel
// always reports D3D_OK, so the game would keep drawing on the half-reset device and
// crash (null dereference, Mali reports); until a Reset succeeds the device reads as
// lost and needing a reset, which the game handles as on Windows.

bool skipPillarboxVBDraw(IDirect3DDevice9* device, uint32_t type, int32_t baseVertexIndex, uint32_t minVertexIndex, uint32_t numVertices, uint32_t startIndex, uint32_t prims) {
    (void)minVertexIndex; (void)numVertices;
    if (ac_d3d9_aspect_ratio <= 1.78f || prims != 2 || !g_stream0.vbAddr || g_stream0.stride < 8) return false;

    uint32_t idxCount = 0;
    if (type == D3DPT_TRIANGLELIST) idxCount = 6;
    else if (type == D3DPT_TRIANGLESTRIP || type == D3DPT_TRIANGLEFAN) idxCount = 4;
    else return false;

    DWORD zEnable = 1;
    device->GetRenderState(D3DRS_ZENABLE, &zEnable);
    if (zEnable != FALSE) return false;

    auto vbIt = bufferShadows.find(g_stream0.vbAddr);
    if (vbIt == bufferShadows.end() || !vbIt->second.guest) return false;

    auto ibIt = bufferShadows.find(g_boundIB);
    if (ibIt == bufferShadows.end() || !ibIt->second.guest) return false;

    auto* nativeIB = nativeObject<IDirect3DIndexBuffer9>(g_boundIB);
    if (!nativeIB) return false;
    D3DINDEXBUFFER_DESC ibDesc{};
    if (FAILED(nativeIB->GetDesc(&ibDesc))) return false;

    uint32_t idxStride = (ibDesc.Format == D3DFMT_INDEX32) ? 4u : (ibDesc.Format == D3DFMT_INDEX16) ? 2u : 0u;
    if (!idxStride || uint64_t(startIndex + idxCount) * idxStride > ibIt->second.size) return false;

    const uint8_t* ibBytes = static_cast<const uint8_t*>(pointer(ibIt->second.guest)) + startIndex * idxStride;
    const uint8_t* vbBytes = static_cast<const uint8_t*>(pointer(vbIt->second.guest));

    uint32_t nw = 0, nh = 0;
    getNativeScreenSize(nw, nh);
    float screenW = float(nw), screenH = float(nh);

    float minX = 1e9f, maxX = -1e9f, minY = 1e9f, maxY = -1e9f;
    for (uint32_t i = 0; i < idxCount; ++i) {
        int64_t rawIdx = 0;
        if (idxStride == 2) {
            uint16_t idx16 = 0;
            std::memcpy(&idx16, ibBytes + i * 2, 2);
            rawIdx = idx16;
        } else {
            uint32_t idx32 = 0;
            std::memcpy(&idx32, ibBytes + i * 4, 4);
            rawIdx = idx32;
        }

        int64_t vIdx = int64_t(baseVertexIndex) + rawIdx;
        if (vIdx < 0) return false;

        uint64_t byteOffset = uint64_t(g_stream0.offset) + uint64_t(vIdx) * g_stream0.stride;
        if (byteOffset + 8 > vbIt->second.size) return false;

        const float* pos = reinterpret_cast<const float*>(vbBytes + byteOffset);
        float x = pos[0], y = pos[1];
        if (!std::isfinite(x) || !std::isfinite(y)) return false;
        minX = std::fmin(minX, x); maxX = std::fmax(maxX, x);
        minY = std::fmin(minY, y); maxY = std::fmax(maxY, y);
    }

    float quadW = maxX - minX;
    float quadH = maxY - minY;

    bool isPixelSideBar = (quadH >= screenH - 4.0f && quadW > 1.0f && quadW <= screenW * 0.35f &&
                           (minX <= 2.0f || maxX >= screenW - 2.0f));
    bool is720pSideBar  = (std::fabs(screenH - 720.0f) > 1.0f && quadH >= 716.0f && quadW > 1.0f && quadW <= 1280.0f * 0.35f &&
                           (minX <= 2.0f || maxX >= 1278.0f));
    bool isClipSideBar  = (minY <= -0.98f && maxY >= 0.98f && quadW > 0.01f && quadW <= 0.70f &&
                           (minX <= -0.98f || maxX >= 0.98f));

    return isPixelSideBar || is720pSideBar || isClipSideBar;
}

bool isNativeBackbufferRenderTarget(IDirect3DDevice9* device, uint32_t nw, uint32_t nh) {
    if (!device || nw == 0 || nh == 0) return false;
    IDirect3DSurface9* rt0 = nullptr;
    if (FAILED(device->GetRenderTarget(0, &rt0)) || !rt0) return false;
    D3DSURFACE_DESC desc{};
    HRESULT hr = rt0->GetDesc(&desc);
    rt0->Release();
    return SUCCEEDED(hr) && desc.Width == nw && desc.Height == nh;
}

bool shouldSkipGameplayBlur(IDirect3DDevice9* device) {
    if (!device) return false;

    IDirect3DSurface9* rt0 = nullptr;
    D3DSURFACE_DESC rtd{};
    if (FAILED(device->GetRenderTarget(0, &rt0)) || !rt0)
        return false;
    rt0->GetDesc(&rtd);

    // Shadow maps (4096x1024) only run in 3D gameplay/cutscenes—never in menus or Profile Select.
    if (rtd.Width >= 2048 && rtd.Height == 1024) {
        g_has3DThisFrame = true;
        rt0->Release();
        return false;
    }

    // Never touch menus, Profile Select, or Start transitions where no shadow maps ran this frame
    if (!g_has3DThisFrame) {
        rt0->Release();
        return false;
    }

    uint32_t nw = 0, nh = 0;
    getNativeScreenSize(nw, nh);

    // 1. Record Scimitar's quarter-res 16:9 gameplay blur buffer (568x320 / nh/4) and skip rendering into it
    if (nh > 0 && rtd.Height == (nh / 4u) && rtd.Width < nw) {
        IDirect3DTexture9* parentTex = nullptr;
        if (SUCCEEDED(rt0->GetContainer(IID_IDirect3DTexture9, reinterpret_cast<void**>(&parentTex))) && parentTex) {
            g_blurOrDepthTextures.insert(parentTex);
            parentTex->Release();
        }
        rt0->Release();
        return true;
    }

    bool isBackbuffer = (rtd.Width == nw && rtd.Height == nh);
    rt0->Release();

    if (!isBackbuffer || g_blurOrDepthTextures.empty())
        return false;

    // 2. When the final composite draws onto the 2800x1280 backbuffer (zWrite == 0):
    //    Replace the blurry 568x320 texture on stage 1 with the sharp 2800x1280 scene texture from stage 0
    //    and let the draw run normally so every frame updates cleanly without freezing or flickering.
    DWORD zWrite = 1;
    device->GetRenderState(D3DRS_ZWRITEENABLE, &zWrite);
    if (zWrite == FALSE) {
        IDirect3DBaseTexture9* t0 = nullptr;
        IDirect3DBaseTexture9* t1 = nullptr;
        device->GetTexture(0, &t0);
        device->GetTexture(1, &t1);

        bool t0IsBlur = (t0 && g_blurOrDepthTextures.find(t0) != g_blurOrDepthTextures.end());
        bool t1IsBlur = (t1 && g_blurOrDepthTextures.find(t1) != g_blurOrDepthTextures.end());

        if (t1IsBlur && t0 && !t0IsBlur) {
            device->SetTexture(1, t0);
            if (t0) t0->Release();
            if (t1) t1->Release();
            return false;
        }
        if (t0IsBlur && (!t1 || t1IsBlur)) {
            if (t0) t0->Release();
            if (t1) t1->Release();
            return true;
        }

        if (t0) t0->Release();
        if (t1) t1->Release();
    }

    return false;
}

bool fixAndDrawOffsetQuad(IDirect3DDevice9* device, uint32_t type, uint32_t prims, const void* data, uint32_t stride) {
    if (ac_d3d9_aspect_ratio <= 1.78f || prims != 2 || !data || stride < 8 || stride > 128 || stride % 4) return false;
    uint32_t vc = (type == D3DPT_TRIANGLELIST) ? 6 : (type == D3DPT_TRIANGLESTRIP || type == D3DPT_TRIANGLEFAN) ? 4 : 0;
    if (!vc) return false;

    float minX = 1e9f, maxX = -1e9f, minY = 1e9f, maxY = -1e9f;
    const uint8_t* b = static_cast<const uint8_t*>(data);
    for (uint32_t i = 0; i < vc; ++i) {
        const float* p = reinterpret_cast<const float*>(b + i * stride);
        if (!std::isfinite(p[0]) || !std::isfinite(p[1])) return false;
        minX = std::fmin(minX, p[0]); maxX = std::fmax(maxX, p[0]);
        minY = std::fmin(minY, p[1]); maxY = std::fmax(maxY, p[1]);
    }

    uint32_t nw = 0, nh = 0;
    getNativeScreenSize(nw, nh);
    if (nw == 0 || nh == 0) return false;

    float w = maxX - minX;
    float h = maxY - minY;

    DWORD zEnable = 1;
    device->GetRenderState(D3DRS_ZENABLE, &zEnable);
    if (zEnable == FALSE && isNativeBackbufferRenderTarget(device, nw, nh)) {
        const float scaleX = (16.0f / 9.0f) / ac_d3d9_aspect_ratio; // 0.81270 on 2800x1280
        bool isFullClip = (minX <= -0.98f && maxX >= 0.98f && minY <= -0.98f && maxY >= 0.98f);
        bool isFullPix  = (minX <= 2.0f && maxX >= float(nw) - 2.0f && minY <= 2.0f && maxY >= float(nh) - 2.0f);

        static int fsLogs = 0;
        if ((isFullClip || isFullPix) && g_has3DThisFrame && fsLogs < 20) {
            ++fsLogs;
            const float* v0 = reinterpret_cast<const float*>(b);
            const float* v1 = reinterpret_cast<const float*>(b + stride);
            const float* v2 = reinterpret_cast<const float*>(b + 2 * stride);
            const float* v3 = reinterpret_cast<const float*>(b + 3 * stride);
            NFS_RUNTIME_LOG(ANDROID_LOG_INFO, "D3D9",
                "3D_FS2D stride=%u min=(%.3f,%.3f) max=(%.3f,%.3f) v0=(%.3f,%.3f,%.4f,%.4f) v1=(%.3f,%.3f,%.4f,%.4f) v2=(%.3f,%.3f,%.4f,%.4f) v3=(%.3f,%.3f,%.4f,%.4f)",
                stride, minX, minY, maxX, maxY,
                v0[0], v0[1], stride >= 20 ? v0[3] : 0.f, stride >= 20 ? v0[4] : 0.f,
                v1[0], v1[1], stride >= 20 ? v1[3] : 0.f, stride >= 20 ? v1[4] : 0.f,
                v2[0], v2[1], stride >= 20 ? v2[3] : 0.f, stride >= 20 ? v2[4] : 0.f,
                v3[0], v3[1], stride >= 20 ? v3[3] : 0.f, stride >= 20 ? v3[4] : 0.f);
        }

        if (isFullClip || isFullPix) {
            uint8_t patched[6 * 128];
            std::memcpy(patched, data, vc * stride);
            bool uvModified = false;
            uint32_t words = stride / 4;
            for (uint32_t i = 0; i < vc; ++i) {
                float* p = reinterpret_cast<float*>(patched + i * stride);
                for (uint32_t k = 2; k < words; ++k) {
                    if (std::fabs(p[k] - scaleX) < 0.005f) {
                        p[k] = 1.0f;
                        uvModified = true;
                    }
                }
            }
            if (uvModified) {
                if (drawQuadAsTriangle(device, type, prims, patched, stride)) return true;
                return SUCCEEDED(device->DrawPrimitiveUP(static_cast<D3DPRIMITIVETYPE>(type), prims, patched, stride));
            }
        }
    }

    // 1. Only shift the 3D composite NDC quad when drawing to the native backbuffer (stops offscreen post-process ghosting)
    if (h >= 1.98f && h <= 2.02f && minY <= -0.98f && maxY >= 0.98f &&
        w >= 1.98f && w <= 2.02f && minX > -0.98f && minX < -0.50f &&
        isNativeBackbufferRenderTarget(device, nw, nh)) {
        float shiftX = minX + 1.0f;

        uint8_t patched[6 * 128];
        std::memcpy(patched, data, vc * stride);
        for (uint32_t i = 0; i < vc; ++i) {
            float* p = reinterpret_cast<float*>(patched + i * stride);
            p[0] -= shiftX;
        }
        if (drawQuadAsTriangle(device, type, prims, patched, stride)) return true;
        return SUCCEEDED(device->DrawPrimitiveUP(static_cast<D3DPRIMITIVETYPE>(type), prims, patched, stride));
    }

    // 2. Extend full-height 16:9 untextured menu dim/gradient overlays across both left & right ultrawide margins
    float expected16x9W = float(nh) * (16.0f / 9.0f);
    if (minY <= 2.0f && maxY >= float(nh) - 2.0f &&
        minX <= 2.0f && std::fabs(maxX - expected16x9W) <= 6.0f) {
        IDirect3DBaseTexture9* tex0 = nullptr;
        device->GetTexture(0, &tex0);
        bool hasTex = (tex0 != nullptr);
        if (tex0) tex0->Release();
        if (!hasTex) {
            float pillar = (float(nw) - expected16x9W) * 0.5f;
            uint8_t patched[6 * 128];
            std::memcpy(patched, data, vc * stride);
            for (uint32_t i = 0; i < vc; ++i) {
                float* p = reinterpret_cast<float*>(patched + i * stride);
                if (p[0] < expected16x9W * 0.5f) p[0] = -pillar;
                else p[0] = expected16x9W + pillar;
            }
            if (drawQuadAsTriangle(device, type, prims, patched, stride)) return true;
            return SUCCEEDED(device->DrawPrimitiveUP(static_cast<D3DPRIMITIVETYPE>(type), prims, patched, stride));
        }
    }

    return false;
}

bool fixAndDrawVBOffsetQuad(IDirect3DDevice9* device, uint32_t type, int32_t baseVertexIndex, uint32_t minVertexIndex, uint32_t numVertices, uint32_t startIndex, uint32_t prims) {
    (void)type; (void)baseVertexIndex; (void)minVertexIndex; (void)numVertices; (void)startIndex;
    if (prims != 2 || !g_has3DThisFrame || g_blurOrDepthTextures.empty())
        return false;

    DWORD zEnable = 1;
    device->GetRenderState(D3DRS_ZENABLE, &zEnable);
    if (zEnable != FALSE)
        return false;

    uint32_t nw = 0, nh = 0;
    getNativeScreenSize(nw, nh);
    if (!isNativeBackbufferRenderTarget(device, nw, nh))
        return false;

    // If Stage 0 or Stage 1 binds a D3DUSAGE_RENDERTARGET texture on a 2D fullscreen quad
    // after 3D rendering, it is Scimitar's PostFX/DOF overlay (which causes the x=2276 seam & blur).
    for (DWORD stage = 0; stage < 2; ++stage) {
        IDirect3DBaseTexture9* tex = nullptr;
        if (SUCCEEDED(device->GetTexture(stage, &tex)) && tex) {
            bool isPostFx = (g_blurOrDepthTextures.find(tex) != g_blurOrDepthTextures.end());
            tex->Release();
            if (isPostFx) return true; // Skip the PostFX overlay completely!
        }
    }
    return false;
}

uint32_t dispatchGuestD3D9(uint32_t token,const uint32_t* args,uint32_t* argumentCount){
    uint32_t kind=(token-methodBase)>>12,method=((token-methodBase)&4095u)>>4;
    // Fast path for the hot IDirect3DDevice9 per-draw/state methods (95%+ of all calls).
    if(__builtin_expect(kind==2&&args[0]==fastDevAddr&&fastDev!=nullptr&&method>17,1)){
        auto device=fastDev;
        switch(method){
        case 57:*argumentCount=3;return device->SetRenderState(static_cast<D3DRENDERSTATETYPE>(args[1]),args[2]);
        case 65:*argumentCount=3;return device->SetTexture(args[1],nativeObject<IDirect3DBaseTexture9>(args[2]));
        case 67:*argumentCount=4;return device->SetTextureStageState(args[1],static_cast<D3DTEXTURESTAGESTATETYPE>(args[2]),args[3]);
        case 69:*argumentCount=4;return device->SetSamplerState(args[1],static_cast<D3DSAMPLERSTATETYPE>(args[2]),args[3]);
        case 81:{
            *argumentCount=4;
            if(shouldSkipGameplayBlur(device)) return D3D_OK;
            return device->DrawPrimitive(static_cast<D3DPRIMITIVETYPE>(args[1]),static_cast<UINT>(args[2]),static_cast<UINT>(args[3]));
        }
        case 82:{
            *argumentCount=7;
            if(shouldSkipGameplayBlur(device)) return D3D_OK;
            if(skipPillarboxVBDraw(device, args[1], static_cast<INT>(args[2]), static_cast<UINT>(args[3]), static_cast<UINT>(args[4]), static_cast<UINT>(args[5]), static_cast<UINT>(args[6]))) return D3D_OK;
            if(fixAndDrawVBOffsetQuad(device, args[1], static_cast<INT>(args[2]), static_cast<UINT>(args[3]), static_cast<UINT>(args[4]), static_cast<UINT>(args[5]), static_cast<UINT>(args[6]))) return D3D_OK;
            return device->DrawIndexedPrimitive(static_cast<D3DPRIMITIVETYPE>(args[1]),static_cast<INT>(args[2]),static_cast<UINT>(args[3]),static_cast<UINT>(args[4]),static_cast<UINT>(args[5]),static_cast<UINT>(args[6]));
        }
        case 83:{
            *argumentCount=5;
            if(shouldSkipGameplayBlur(device)) return D3D_OK;
            if(fixAndDrawVBOffsetQuad(device, args[1], 0, 0, 0, 0, args[2])) return D3D_OK;
            const void* ptr = pointer(args[3]);
            if(skipPillarboxDraw(device, args[1], args[2], ptr, args[4])) return D3D_OK;
            if(fixAndDrawOffsetQuad(device, args[1], args[2], ptr, args[4])) return D3D_OK;
            if(drawQuadAsTriangle(device, args[1], args[2], ptr, args[4])) return D3D_OK;
            return device->DrawPrimitiveUP(static_cast<D3DPRIMITIVETYPE>(args[1]), static_cast<UINT>(args[2]), ptr, static_cast<UINT>(args[4]));
        }
        case 84:{
            *argumentCount=9;
            if(shouldSkipGameplayBlur(device)) return D3D_OK;
            const void* vptr = pointer(args[7]);
            if(skipPillarboxDraw(device, args[1], args[4], vptr, args[8])) return D3D_OK;
            return device->DrawIndexedPrimitiveUP(static_cast<D3DPRIMITIVETYPE>(args[1]),static_cast<UINT>(args[2]),static_cast<UINT>(args[3]),static_cast<UINT>(args[4]),static_cast<const void*>(pointer(args[5])),static_cast<D3DFORMAT>(args[6]),vptr,static_cast<UINT>(args[8]));
        }
        case 87:*argumentCount=2;return device->SetVertexDeclaration(nativeObject<IDirect3DVertexDeclaration9>(args[1]));
        case 92:*argumentCount=2;return device->SetVertexShader(nativeObject<IDirect3DVertexShader9>(args[1]));
        case 94:{*argumentCount=4;
            const float* src=static_cast<const float*>(pointer(args[2]));
            uint32_t count=args[3];
            if(src&&count>=4&&count<=64&&ac_d3d9_aspect_ratio>1.78f){
                float fixed[256];
                bool modified=false;
                const float targetAspect = 16.0f / 9.0f;
                const float scaleX = targetAspect / ac_d3d9_aspect_ratio;

                for(uint32_t reg=0; reg+4<=count; ++reg){
                    const float* m = src + reg*4;
                    // 1. Center Scimitar's 2D UI Orthographic Matrix (m00 = 2/nw, m11 = -2/nh, m3 = -1.0, m7 = +1.0, m15 = 1.0)
                    if(std::fabs(m[15]-1.0f)<1e-4f && std::fabs(m[11])<1e-4f && std::fabs(m[14])<1e-4f &&
                       m[0]>0.0004f && m[0]<0.005f && m[5]<-0.0004f && m[5]>-0.005f &&
                       std::fabs(m[3]+1.0f)<1e-3f && std::fabs(m[7]-1.0f)<1e-3f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[reg*4 + 3] = -1.0f + (1.0f - scaleX); // shifts UI +262 px right to dead-center
                        continue;
                    }
                    // 2. Column-Major 3D View*Proj / Proj widescreen FOV fix
                    float c0 = std::sqrt(m[0]*m[0] + m[4]*m[4] + m[8]*m[8]);
                    float c1 = std::sqrt(m[1]*m[1] + m[5]*m[5] + m[9]*m[9]);
                    float cw = std::sqrt(m[3]*m[3] + m[7]*m[7] + m[11]*m[11]);
                    if(c0>0.2f && c1>0.2f && std::fabs(cw - 1.0f)<0.02f && std::fabs((c1/c0) - targetAspect)<0.015f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[reg*4 + 0] *= scaleX;
                        fixed[reg*4 + 4] *= scaleX;
                        fixed[reg*4 + 8] *= scaleX;
                        fixed[reg*4 + 12] *= scaleX;
                        continue;
                    }
                    // 3. Row-Major 3D View*Proj / Proj widescreen FOV fix
                    float r0 = std::sqrt(m[0]*m[0] + m[1]*m[1] + m[2]*m[2]);
                    float r1 = std::sqrt(m[4]*m[4] + m[5]*m[5] + m[6]*m[6]);
                    float rw = std::sqrt(m[12]*m[12] + m[13]*m[13] + m[14]*m[14]);
                    if(r0>0.2f && r1>0.2f && std::fabs(rw - 1.0f)<0.02f && std::fabs((r1/r0) - targetAspect)<0.015f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[reg*4 + 0] *= scaleX;
                        fixed[reg*4 + 1] *= scaleX;
                        fixed[reg*4 + 2] *= scaleX;
                        fixed[reg*4 + 3] *= scaleX;
                    }
                }
                if(modified) return device->SetVertexShaderConstantF(args[1],fixed,count);
            }
            return device->SetVertexShaderConstantF(args[1],src,count);}
        case 96:*argumentCount=4;return device->SetVertexShaderConstantI(args[1],static_cast<const int*>(pointer(args[2])),args[3]);
        case 98:*argumentCount=4;return device->SetVertexShaderConstantB(args[1],static_cast<const BOOL*>(pointer(args[2])),args[3]);
        case 100:{
            *argumentCount=5;
            if(args[0] == fastDevAddr && args[1] == 0){
                g_stream0 = { args[2], args[3], args[4] };
            }
            return device->SetStreamSource(args[1],nativeObject<IDirect3DVertexBuffer9>(args[2]),args[3],args[4]);
        }
        case 102:*argumentCount=3;return device->SetStreamSourceFreq(args[1],args[2]);
        case 104:{
            *argumentCount=2;
            g_boundIB = args[1];
            return device->SetIndices(nativeObject<IDirect3DIndexBuffer9>(args[1]));
        }
        case 107:*argumentCount=2;return device->SetPixelShader(nativeObject<IDirect3DPixelShader9>(args[1]));
        case 109:{*argumentCount=4;
            const float* src=static_cast<const float*>(pointer(args[2]));
            uint32_t count=args[3];
            if(src && count>=1 && count<=64 && ac_d3d9_aspect_ratio>1.78f){
                uint32_t nw=0, nh=0;
                getNativeScreenSize(nw, nh);
                const float scaleX     = (16.0f / 9.0f) / ac_d3d9_aspect_ratio; // 0.81270 on 2800x1280
                const float rcp16x9W   = (nh > 0) ? (1.0f / (float(nh) * (16.0f / 9.0f))) : 0.0f; // 1/2275.56 = 0.00043945
                const float rcpNativeW = (nw > 0) ? (1.0f / float(nw)) : 0.0f;                     // 1/2800    = 0.00035714
                float fixed[256];
                bool modified = false;
                for(uint32_t i=0; i<count*4; ++i){
                    if(std::fabs(src[i] - scaleX) < 0.002f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[i] = 1.0f;
                    } else if(rcp16x9W > 0.0f && std::fabs(src[i] - rcp16x9W) < 1e-6f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[i] = rcpNativeW;
                    }
                }
                if(modified) return device->SetPixelShaderConstantF(args[1], fixed, count);
            }
            return device->SetPixelShaderConstantF(args[1],src,count);}
        case 111:*argumentCount=4;return device->SetPixelShaderConstantI(args[1],static_cast<const int*>(pointer(args[2])),args[3]);
        case 113:*argumentCount=4;return device->SetPixelShaderConstantB(args[1],static_cast<const BOOL*>(pointer(args[2])),args[3]);
        default:break;
        }
    }
    Object* entry=findObject(args[0]);
    if(__builtin_expect(!entry||static_cast<uint32_t>(entry->kind)!=kind,0)){
        NFS_RUNTIME_LOG(ANDROID_LOG_ERROR,"D3D9","Invalid D3D9 COM call object=%08x token=%08x kind=%u method=%u actualKind=%u",args[0],token,kind,method,
            entry?static_cast<uint32_t>(entry->kind):0);
        throw std::runtime_error("Invalid guest D3D9 COM object");
    }
    auto object=entry->native;
    if(kind==2&&!fastDev){fastDevAddr=args[0];fastDev=static_cast<IDirect3DDevice9*>(object);}
    // Android may replace ANativeWindow after backgrounding, even at the same
    // pointer address. Override the destination with this surface generation so
    // DXVK recreates its presenter while keeping the game's device/resources.
    if(__builtin_expect((kind==2&&method==17)||(kind==13&&method==3),0)){
        g_has3DThisFrame = false;
        ++g_frameCounter;
        *argumentCount=kind==2?5:6;auto window=dxvkAndroidGetWindowHandle();
        if(!window||deviceResetPending)return D3DERR_DEVICELOST;
        auto source=static_cast<const RECT*>(pointer(args[1])),destination=static_cast<const RECT*>(pointer(args[2]));
        auto dirty=static_cast<const RGNDATA*>(pointer(args[4]));
        if(kind==2){auto dev=static_cast<IDirect3DDevice9*>(object);applyPostEnhance(dev);frameCheck(dev);}
        else{IDirect3DDevice9* d=nullptr;if(SUCCEEDED(static_cast<IDirect3DSwapChain9*>(object)->GetDevice(&d))&&d){applyPostEnhance(d);frameCheck(d);d->Release();}}
        return kind==2?static_cast<IDirect3DDevice9*>(object)->Present(source,destination,window,dirty):
            static_cast<IDirect3DSwapChain9*>(object)->Present(source,destination,window,dirty,args[5]);
    }
    // Log the first calls of each method; tokens span 0x7e000000..0x7e00ffff.
    static uint8_t methodCalls[4096];auto& calls=methodCalls[((token-methodBase)>>4)&4095];
    if(__builtin_expect(calls<3,0)&&++calls)NFS_RUNTIME_LOG(ANDROID_LOG_INFO,"D3D9","D3D9 COM kind=%u method=%u",kind,method);
    // Counts belong to the guest COM wrapper. DXVK texture subresources
    // delegate AddRef/Release to their parent texture, so native counts can
    // include ownership through a different guest object. Returning them made
    // the game's release-until-zero loop call an already freed surface wrapper.
    if(method==1){*argumentCount=1;object->AddRef();return ++entry->references;}
    if(method==2){*argumentCount=1;
        // The game's detail rebuild releases the cube parent after every face
        // lookup, although only its first Release owns a parent reference.
        // Keep the callable wrapper until the acquired faces are released.
        if(!entry->references){
            if(entry->children)return 0;
            throw std::runtime_error("D3D9 COM Release without owned reference");
        }
        auto nativeReferences=object->Release();uint32_t references=--entry->references;
        if(!references){
            if(entry->children)return uint32_t(nativeReferences);
            auto parent=entry->parent;retireGuestObject(args[0]);
            if(parent){auto owner=objects.find(parent);if(owner!=objects.end()&&!--owner->second.children&&!owner->second.references)retireGuestObject(parent);}
        }
        return references;}
    if(method==0){
        *argumentCount=3;IUnknown* result=nullptr;HRESULT status=object->QueryInterface(*static_cast<const GUID*>(pointer(args[1])),reinterpret_cast<void**>(&result));
        if(SUCCEEDED(status))write(args[2],wrap(result,entry->kind));else write(args[2],0);return status;
    }
    if(kind==1){
        auto d3d=static_cast<IDirect3D9*>(object);
        switch(method){
        case 3:*argumentCount=2;return D3DERR_NOTAVAILABLE;
        case 4:*argumentCount=1;return d3d->GetAdapterCount();
        case 5:*argumentCount=4;return d3d->GetAdapterIdentifier(args[1],args[2],static_cast<D3DADAPTER_IDENTIFIER9*>(pointer(args[3])));
        case 6:{*argumentCount=3;uint32_t count=d3d->GetAdapterModeCount(args[1],static_cast<D3DFORMAT>(args[2]));return count>0?count+1:1;}
        case 7:{*argumentCount=5;uint32_t count=d3d->GetAdapterModeCount(args[1],static_cast<D3DFORMAT>(args[2]));if(args[3]==count){auto* mode=static_cast<D3DDISPLAYMODE*>(pointer(args[4]));if(!mode)return D3DERR_INVALIDCALL;getNativeScreenSize(mode->Width,mode->Height);mode->RefreshRate=60;mode->Format=static_cast<D3DFORMAT>(args[2]);return D3D_OK;}return d3d->EnumAdapterModes(args[1],static_cast<D3DFORMAT>(args[2]),args[3],static_cast<D3DDISPLAYMODE*>(pointer(args[4])));}
        case 8:{*argumentCount=3;auto* mode=static_cast<D3DDISPLAYMODE*>(pointer(args[2]));HRESULT hr=d3d->GetAdapterDisplayMode(args[1],mode);if(SUCCEEDED(hr)&&mode)getNativeScreenSize(mode->Width,mode->Height);return hr;}
        case 9:*argumentCount=6;return d3d->CheckDeviceType(args[1],static_cast<D3DDEVTYPE>(args[2]),static_cast<D3DFORMAT>(args[3]),static_cast<D3DFORMAT>(args[4]),args[5]);
        case 10:{*argumentCount=7;auto format=static_cast<D3DFORMAT>(args[6]);auto type=static_cast<D3DRESOURCETYPE>(args[5]);
            if((args[4]&D3DUSAGE_RENDERTARGET) && type==D3DRTYPE_TEXTURE) return D3DERR_NOTAVAILABLE;
            HRESULT status=d3d->CheckDeviceFormat(args[1],static_cast<D3DDEVTYPE>(args[2]),static_cast<D3DFORMAT>(args[3]),args[4],type,format);
            if(FAILED(status)&&compressedFormat(format)&&!(args[4]&(D3DUSAGE_RENDERTARGET|D3DUSAGE_DEPTHSTENCIL))&&(type==D3DRTYPE_TEXTURE||type==D3DRTYPE_CUBETEXTURE||type==D3DRTYPE_SURFACE))
                status=d3d->CheckDeviceFormat(args[1],static_cast<D3DDEVTYPE>(args[2]),static_cast<D3DFORMAT>(args[3]),args[4],type,D3DFMT_A8B8G8R8);
            return status;}
        case 11:*argumentCount=7;return d3d->CheckDeviceMultiSampleType(args[1],static_cast<D3DDEVTYPE>(args[2]),static_cast<D3DFORMAT>(args[3]),args[4],static_cast<D3DMULTISAMPLE_TYPE>(args[5]),static_cast<DWORD*>(pointer(args[6])));
        case 12:*argumentCount=6;return d3d->CheckDepthStencilMatch(args[1],static_cast<D3DDEVTYPE>(args[2]),static_cast<D3DFORMAT>(args[3]),static_cast<D3DFORMAT>(args[4]),static_cast<D3DFORMAT>(args[5]));
        case 13:*argumentCount=5;return d3d->CheckDeviceFormatConversion(args[1],static_cast<D3DDEVTYPE>(args[2]),static_cast<D3DFORMAT>(args[3]),static_cast<D3DFORMAT>(args[4]));
        case 14:*argumentCount=4;return d3d->GetDeviceCaps(args[1],static_cast<D3DDEVTYPE>(args[2]),static_cast<D3DCAPS9*>(pointer(args[3])));
        case 15:*argumentCount=2;return d3d->GetAdapterMonitor(args[1])?0xf0000300:0;
        case 16:{
            *argumentCount=7;auto p=static_cast<const uint32_t*>(pointer(args[5]));if(!p||!args[6])return D3DERR_INVALIDCALL;
            if(!hostWindow.load())throw std::runtime_error("D3D9 CreateDevice requires Android surface");
            surfaceRequested=true;auto deadline=std::chrono::steady_clock::now()+std::chrono::seconds(10);
            while(!surfaceAvailable){if(std::chrono::steady_clock::now()>deadline)throw std::runtime_error("Android surface handover timed out");std::this_thread::sleep_for(std::chrono::milliseconds(1));}
            auto window=dxvkAndroidGetWindowHandle();if(!window)return D3DERR_DEVICELOST;
            uint32_t nw=0,nh=0;getNativeScreenSize(nw,nh);
            D3DPRESENT_PARAMETERS parameters{};parameters.BackBufferWidth=nw;parameters.BackBufferHeight=nh;parameters.BackBufferFormat=static_cast<D3DFORMAT>(p[2]);parameters.BackBufferCount=hostBackBufferCount(p[3]);
            parameters.MultiSampleType=static_cast<D3DMULTISAMPLE_TYPE>(p[4]);parameters.MultiSampleQuality=p[5];parameters.SwapEffect=static_cast<D3DSWAPEFFECT>(p[6]);parameters.hDeviceWindow=window;
            parameters.Windowed=p[8];parameters.EnableAutoDepthStencil=p[9];parameters.AutoDepthStencilFormat=static_cast<D3DFORMAT>(p[10]);parameters.Flags=p[11];parameters.FullScreen_RefreshRateInHz=p[12];parameters.PresentationInterval=hostPresentInterval();
            applySgsrMsaa4x(d3d, args[1], parameters);
            DWORD behaviorFlags = args[4] | D3DCREATE_MULTITHREADED;
            IDirect3DDevice9* device=nullptr;HRESULT status=d3d->CreateDevice(args[1],static_cast<D3DDEVTYPE>(args[2]),window,behaviorFlags,&parameters,&device);
            NFS_RUNTIME_LOG(ANDROID_LOG_INFO,"D3D9","D3D9 backbuffer %ux%u MSAA=%u CreateDevice result=%08x",parameters.BackBufferWidth,parameters.BackBufferHeight,unsigned(parameters.MultiSampleType),uint32_t(status));
            // Without a device the game carries on and faults later in its own
            // code (PowerVR GE8322 reports): after its retry also fails, stop
            // here with the reason instead.
            static unsigned failures=0;failures=FAILED(status)?failures+1:0;
            if(FAILED(status)&&failures<2)return status;
            if(FAILED(status))throw std::runtime_error("La GPU no pudo crear el dispositivo grafico (Vulkan, CreateDevice "+
                std::to_string(uint32_t(status))+"). Usa \"Probar driver\" en el launcher para ver que le falta.");
            write(args[6],wrap(device,Kind::Device));return status;
        }
        }
    }
    if(kind==2){auto device=static_cast<IDirect3DDevice9*>(object);switch(method){
        case 9:{*argumentCount=2;D3DDEVICE_CREATION_PARAMETERS p{};HRESULT status=device->GetCreationParameters(&p);if(SUCCEEDED(status)){write(args[1],p.AdapterOrdinal);write(args[1]+4,p.DeviceType);write(args[1]+8,0xf0000301);write(args[1]+12,p.BehaviorFlags);}return status;}
        case 13:{*argumentCount=3;auto p=presentation(args[1]);IDirect3DSwapChain9* result=nullptr;HRESULT status=device->CreateAdditionalSwapChain(&p,&result);write(args[2],SUCCEEDED(status)?wrap(result,Kind::SwapChain):0);return status;}
        case 16:{*argumentCount=2;auto p=presentation(args[1]);HRESULT status=D3DERR_DEVICELOST;
            {
                IDirect3D9* d3d = nullptr;
                D3DDEVICE_CREATION_PARAMETERS cp{};
                if (SUCCEEDED(device->GetDirect3D(&d3d)) && d3d) {
                    device->GetCreationParameters(&cp);
                    applySgsrMsaa4x(d3d, cp.AdapterOrdinal, p);
                    d3d->Release();
                }
            }
            releasePostEnhance();
            clearObjCache();
            // DXVK throws (DxvkError) when it cannot rebuild the swap chain; Windows
            // would report a lost device, which the game retries (Mali G615 report).
            // The old Android window can stay busy for a moment: retry once before giving up.
            for(int attempt=0;attempt<2;++attempt){
                try{status=device->Reset(&p);break;}catch(...){
                    NFS_RUNTIME_LOG(ANDROID_LOG_ERROR,"D3D9","D3D9 Reset raised a DXVK error (attempt %d)",attempt+1);status=D3DERR_DEVICELOST;
                    if(!attempt)std::this_thread::sleep_for(std::chrono::milliseconds(100));}
            }
            deviceResetPending=status==D3DERR_DEVICELOST;
            NFS_RUNTIME_LOG(ANDROID_LOG_INFO,"D3D9","D3D9 Reset backbuffer %ux%u MSAA=%u result=%08x",p.BackBufferWidth,p.BackBufferHeight,unsigned(p.MultiSampleType),uint32_t(status));return status;}
        case 23:{*argumentCount=9;if(args[8])throw std::runtime_error("Shared texture handle pending");if(!args[7])return D3DERR_INVALIDCALL;
            uint32_t texW=args[1], texH=args[2];
            if((args[4]&D3DUSAGE_RENDERTARGET)){
                uint32_t nw=0, nh=0;
                getNativeScreenSize(nw, nh);
                adjustUltrawideRTSize(texW, texH, nw, nh);
            }
            auto original=static_cast<D3DFORMAT>(args[5]),format=nativeTextureFormat(device,original,args[4],D3DRTYPE_TEXTURE);IDirect3DTexture9* texture=nullptr;
            HRESULT status=device->CreateTexture(texW,texH,args[3],args[4],format,static_cast<D3DPOOL>(args[6]),&texture,nullptr);
            uint32_t address=SUCCEEDED(status)?wrap(texture,Kind::Texture):0;
            if(address&&format!=original){objects.at(address).compressed.texture=std::make_shared<CompressedTexture>(original,texW,texH,texture->GetLevelCount(),1);NFS_RUNTIME_LOG(ANDROID_LOG_INFO,"D3D9","CPU DXT fallback texture %ux%u format=%u",texW,texH,original);}
            write(args[7],address);return status;}
        case 25:{*argumentCount=8;if(args[7])throw std::runtime_error("Shared cube handle pending");if(!args[6])return D3DERR_INVALIDCALL;
            auto original=static_cast<D3DFORMAT>(args[4]),format=nativeTextureFormat(device,original,args[3],D3DRTYPE_CUBETEXTURE);IDirect3DCubeTexture9* texture=nullptr;
            HRESULT status=device->CreateCubeTexture(args[1],args[2],args[3],format,static_cast<D3DPOOL>(args[5]),&texture,nullptr);
            uint32_t address=SUCCEEDED(status)?wrap(texture,Kind::Cube):0;
            if(address&&format!=original)objects.at(address).compressed.texture=std::make_shared<CompressedTexture>(original,args[1],args[1],texture->GetLevelCount(),6);
            write(args[6],address);return status;}
        case 28:{*argumentCount=9;IDirect3DSurface9* object7=nullptr;if(args[8])throw std::runtime_error("D3D9 shared resource handles pending");
            uint32_t rtW=static_cast<UINT>(args[1]), rtH=static_cast<UINT>(args[2]);
            uint32_t nw=0, nh=0;
            getNativeScreenSize(nw, nh);
            adjustUltrawideRTSize(rtW, rtH, nw, nh);
            HRESULT status=device->CreateRenderTarget(rtW,rtH,static_cast<D3DFORMAT>(args[3]),static_cast<D3DMULTISAMPLE_TYPE>(args[4]),static_cast<DWORD>(args[5]),static_cast<WINBOOL>(args[6]),args[7]?&object7:nullptr,nullptr);if(args[7])write(args[7],SUCCEEDED(status)?wrap(object7,Kind::Surface):0);return status;}
        case 29:{*argumentCount=9;IDirect3DSurface9* object7=nullptr;if(args[8])throw std::runtime_error("D3D9 shared resource handles pending");
            uint32_t dsW=static_cast<UINT>(args[1]), dsH=static_cast<UINT>(args[2]);
            uint32_t nw=0, nh=0;
            getNativeScreenSize(nw, nh);
            adjustUltrawideRTSize(dsW, dsH, nw, nh);
            HRESULT status=device->CreateDepthStencilSurface(dsW,dsH,static_cast<D3DFORMAT>(args[3]),static_cast<D3DMULTISAMPLE_TYPE>(args[4]),static_cast<DWORD>(args[5]),static_cast<WINBOOL>(args[6]),args[7]?&object7:nullptr,nullptr);if(args[7])write(args[7],SUCCEEDED(status)?wrap(object7,Kind::Surface):0);return status;}
        case 34:{*argumentCount=6;
            auto* srcSurf=nativeObject<IDirect3DSurface9>(args[1]);
            auto* dstSurf=nativeObject<IDirect3DSurface9>(args[3]);
            const RECT* src=static_cast<const RECT*>(pointer(args[2]));
            const RECT* dst=static_cast<const RECT*>(pointer(args[4]));
            auto filter=static_cast<D3DTEXTUREFILTERTYPE>(args[5]);
            if(srcSurf && dstSurf && srcSurf != dstSurf){
                D3DSURFACE_DESC sd{}, dd{};
                uint32_t nw=0, nh=0;
                getNativeScreenSize(nw, nh);
                if(SUCCEEDED(srcSurf->GetDesc(&sd)) && SUCCEEDED(dstSurf->GetDesc(&dd))){
                    // Clear ANY PostFX surface (both full-res 2800x1280 and half-res) copied from the backbuffer
                    // during cutscenes, dialogues, or target lock-on so zero blurry ghost can draw.
                    if(sd.Width==nw && sd.Height==nh && dd.Width>=64 && dd.Height>=64){
                        return device->ColorFill(dstSurf, nullptr, 0);
                    }
                    if(getSgsrMode()==1 && sd.Width < dd.Width && sd.Height < dd.Height){
                        return device->StretchRect(srcSurf, src, dstSurf, nullptr, D3DTEXF_LINEAR);
                    }
                }
            }
            return device->StretchRect(srcSurf, src, dstSurf, dst, filter);}
        case 37:{*argumentCount=3;
            auto* rtSurf=nativeObject<IDirect3DSurface9>(args[2]);
            HRESULT status=device->SetRenderTarget(static_cast<DWORD>(args[1]),rtSurf);
            if(SUCCEEDED(status) && args[1]==0 && rtSurf){
                D3DSURFACE_DESC desc{};
                uint32_t nw=0, nh=0;
                getNativeScreenSize(nw, nh);
                if(SUCCEEDED(rtSurf->GetDesc(&desc)) && desc.Width != desc.Height && !(desc.Width==nw && desc.Height==nh)){
                    device->ColorFill(rtSurf, nullptr, 0);
                }
            }
            return status;}
        case 43:{
            *argumentCount=7;
            const D3DRECT* rects=static_cast<const D3DRECT*>(pointer(args[2]));
            uint32_t count=static_cast<uint32_t>(args[1]);
            if(rects && count==1){
                uint32_t nw=0, nh=0;
                getNativeScreenSize(nw, nh);
                if(nw>0 && nh>0 && rects[0].y1==0 && rects[0].y2==int(nh) && rects[0].x1>0 && rects[0].x2<int(nw)){
                    D3DRECT fullRect={0, 0, int(nw), int(nh)};
                    return device->Clear(1, &fullRect, static_cast<DWORD>(args[3]), static_cast<D3DCOLOR>(args[4]), floatValue(args[5]), static_cast<DWORD>(args[6]));
                }
            }
            return device->Clear(count, rects, static_cast<DWORD>(args[3]), static_cast<D3DCOLOR>(args[4]), floatValue(args[5]), static_cast<DWORD>(args[6]));
        }
        case 47:{
            *argumentCount=2;
            auto* vp=static_cast<const D3DVIEWPORT9*>(pointer(args[1]));
            if(!vp)return D3DERR_INVALIDCALL;
            D3DVIEWPORT9 full=*vp;
            uint32_t nw=0, nh=0;
            getNativeScreenSize(nw, nh);
            if(nw>0 && nh>0 && full.Y==0 && full.Height==nh && full.X>0 && full.Width<nw){
                full.X=0;
                full.Width=nw;
            }
            return device->SetViewport(&full);
        }
        case 75:{
            *argumentCount=2;
            const RECT* rc=static_cast<const RECT*>(pointer(args[1]));
            if(!rc)return D3DERR_INVALIDCALL;
            RECT fixed=*rc;
            uint32_t nw=0, nh=0;
            getNativeScreenSize(nw, nh);
            if(nw>0 && nh>0 && fixed.top==0 && fixed.bottom==int(nh) && fixed.left>0 && fixed.right<int(nw)){
                fixed.left=0;
                fixed.right=int(nw);
            }
            return device->SetScissorRect(&fixed);
        }
        case 81:{
            *argumentCount=4;
            if(shouldSkipGameplayBlur(device)) return D3D_OK;
            return device->DrawPrimitive(static_cast<D3DPRIMITIVETYPE>(args[1]),static_cast<UINT>(args[2]),static_cast<UINT>(args[3]));
        }
        case 82:{
            *argumentCount=7;
            if(shouldSkipGameplayBlur(device)) return D3D_OK;
            if(skipPillarboxVBDraw(device, args[1], static_cast<INT>(args[2]), static_cast<UINT>(args[3]), static_cast<UINT>(args[4]), static_cast<UINT>(args[5]), static_cast<UINT>(args[6]))) return D3D_OK;
            if(fixAndDrawVBOffsetQuad(device, args[1], static_cast<INT>(args[2]), static_cast<UINT>(args[3]), static_cast<UINT>(args[4]), static_cast<UINT>(args[5]), static_cast<UINT>(args[6]))) return D3D_OK;
            return device->DrawIndexedPrimitive(static_cast<D3DPRIMITIVETYPE>(args[1]),static_cast<INT>(args[2]),static_cast<UINT>(args[3]),static_cast<UINT>(args[4]),static_cast<UINT>(args[5]),static_cast<UINT>(args[6]));
        }
        case 83:{
            *argumentCount=5;
            if(shouldSkipGameplayBlur(device)) return D3D_OK;
            const void* ptr = pointer(args[3]);
            if(skipPillarboxDraw(device, args[1], args[2], ptr, args[4])) return D3D_OK;
            if(fixAndDrawOffsetQuad(device, args[1], args[2], ptr, args[4])) return D3D_OK;
            if(drawQuadAsTriangle(device, args[1], args[2], ptr, args[4])) return D3D_OK;
            return device->DrawPrimitiveUP(static_cast<D3DPRIMITIVETYPE>(args[1]), static_cast<UINT>(args[2]), ptr, static_cast<UINT>(args[4]));
        }
        case 84:{
            *argumentCount=9;
            if(shouldSkipGameplayBlur(device)) return D3D_OK;
            const void* vptr = pointer(args[7]);
            if(skipPillarboxDraw(device, args[1], args[4], vptr, args[8])) return D3D_OK;
            return device->DrawIndexedPrimitiveUP(static_cast<D3DPRIMITIVETYPE>(args[1]),static_cast<UINT>(args[2]),static_cast<UINT>(args[3]),static_cast<UINT>(args[4]),static_cast<const void*>(pointer(args[5])),static_cast<D3DFORMAT>(args[6]),vptr,static_cast<UINT>(args[8]));
        }
        case 94:{*argumentCount=4;
            const float* src=static_cast<const float*>(pointer(args[2]));
            uint32_t count=args[3];
            if(src&&count>=4&&count<=64&&ac_d3d9_aspect_ratio>1.78f){
                float fixed[256];
                bool modified=false;
                const float targetAspect = 16.0f / 9.0f;
                const float scaleX = targetAspect / ac_d3d9_aspect_ratio;

                for(uint32_t reg=0; reg+4<=count; ++reg){
                    const float* m = src + reg*4;
                    if(std::fabs(m[15]-1.0f)<1e-4f && std::fabs(m[11])<1e-4f && std::fabs(m[14])<1e-4f &&
                        m[0]>0.0004f && m[0]<0.005f && m[5]<-0.0004f && m[5]>-0.005f &&
                        std::fabs(m[3]+1.0f)<1e-3f && std::fabs(m[7]-1.0f)<1e-3f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[reg*4 + 3] = -1.0f + (1.0f - scaleX);
                        continue;
                    }
                    float c0 = std::sqrt(m[0]*m[0] + m[4]*m[4] + m[8]*m[8]);
                    float c1 = std::sqrt(m[1]*m[1] + m[5]*m[5] + m[9]*m[9]);
                    float cw = std::sqrt(m[3]*m[3] + m[7]*m[7] + m[11]*m[11]);
                    if(c0>0.2f && c1>0.2f && std::fabs(cw - 1.0f)<0.02f && std::fabs((c1/c0) - targetAspect)<0.015f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[reg*4 + 0] *= scaleX;
                        fixed[reg*4 + 4] *= scaleX;
                        fixed[reg*4 + 8] *= scaleX;
                        fixed[reg*4 + 12] *= scaleX;
                        continue;
                    }
                    float r0 = std::sqrt(m[0]*m[0] + m[1]*m[1] + m[2]*m[2]);
                    float r1 = std::sqrt(m[4]*m[4] + m[5]*m[5] + m[6]*m[6]);
                    float rw = std::sqrt(m[12]*m[12] + m[13]*m[13] + m[14]*m[14]);
                    if(r0>0.2f && r1>0.2f && std::fabs(rw - 1.0f)<0.02f && std::fabs((r1/r0) - targetAspect)<0.015f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[reg*4 + 0] *= scaleX;
                        fixed[reg*4 + 1] *= scaleX;
                        fixed[reg*4 + 2] *= scaleX;
                        fixed[reg*4 + 3] *= scaleX;
                    }
                }
                if(modified) return device->SetVertexShaderConstantF(args[1],fixed,count);
            }
            return device->SetVertexShaderConstantF(args[1],src,count);}
        case 100:{
            *argumentCount=5;
            if(args[1]==0) g_stream0 = { args[2], args[3], args[4] };
            return device->SetStreamSource(static_cast<UINT>(args[1]),nativeObject<IDirect3DVertexBuffer9>(args[2]),static_cast<UINT>(args[3]),static_cast<UINT>(args[4]));
        }
        case 104:{
            *argumentCount=2;
            g_boundIB = args[1];
            return device->SetIndices(nativeObject<IDirect3DIndexBuffer9>(args[1]));
        }
        case 109:{*argumentCount=4;
            const float* src=static_cast<const float*>(pointer(args[2]));
            uint32_t count=args[3];
            if(src && count>=1 && count<=64 && ac_d3d9_aspect_ratio>1.78f){
                uint32_t nw=0, nh=0;
                getNativeScreenSize(nw, nh);
                const float scaleX     = (16.0f / 9.0f) / ac_d3d9_aspect_ratio; // 0.81270 on 2800x1280
                const float rcp16x9W   = (nh > 0) ? (1.0f / (float(nh) * (16.0f / 9.0f))) : 0.0f; // 1/2275.56 = 0.00043945
                const float rcpNativeW = (nw > 0) ? (1.0f / float(nw)) : 0.0f;                     // 1/2800    = 0.00035714
                float fixed[256];
                bool modified = false;
                for(uint32_t i=0; i<count*4; ++i){
                    if(std::fabs(src[i] - scaleX) < 0.002f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[i] = 1.0f;
                    } else if(rcp16x9W > 0.0f && std::fabs(src[i] - rcp16x9W) < 1e-6f){
                        if(!modified){ std::memcpy(fixed, src, count*16u); modified=true; }
                        fixed[i] = rcpNativeW;
                    }
                }
                if(modified) return device->SetPixelShaderConstantF(args[1], fixed, count);
            }
            return device->SetPixelShaderConstantF(args[1],src,count);}

#include "d3d9_device_methods.inc"
    }}
    if(kind==3){auto texture=static_cast<IDirect3DTexture9*>(object);
        if(method==17){*argumentCount=3;auto desc=static_cast<D3DSURFACE_DESC*>(pointer(args[2]));HRESULT status=texture->GetLevelDesc(args[1],desc);if(SUCCEEDED(status))describeOriginal(args[0],desc);return status;}
        if(method==18){*argumentCount=3;IDirect3DSurface9* surface=nullptr;HRESULT status=texture->GetSurfaceLevel(args[1],&surface);uint32_t address=SUCCEEDED(status)?wrap(surface,Kind::Surface):0;if(address){attachTextureSurface(args[0],address);auto view=compressionView(args[0]);view.level=args[1];objects.at(address).compressed=view;}write(args[2],address);return status;}
        if(method==19){*argumentCount=5;return lockTexture(args[0],args[1],args[2],static_cast<const RECT*>(pointer(args[3])),args[4]);}
        if(method==20){*argumentCount=2;copyLockBack(args[0],args[1]);HRESULT status=texture->UnlockRect(args[1]);releaseLock(args[0],args[1]);return status;}}
    if(kind==4){auto texture=static_cast<IDirect3DCubeTexture9*>(object);
        if(method==17){*argumentCount=3;auto desc=static_cast<D3DSURFACE_DESC*>(pointer(args[2]));HRESULT status=texture->GetLevelDesc(args[1],desc);if(SUCCEEDED(status))describeOriginal(args[0],desc);return status;}
        if(method==18){*argumentCount=4;IDirect3DSurface9* surface=nullptr;HRESULT status=texture->GetCubeMapSurface(static_cast<D3DCUBEMAP_FACES>(args[1]),args[2],&surface);uint32_t address=SUCCEEDED(status)?wrap(surface,Kind::Surface):0;if(address){attachTextureSurface(args[0],address);auto view=compressionView(args[0]);view.face=args[1];view.level=args[2];objects.at(address).compressed=view;}write(args[3],address);return status;}
        if(method==19){*argumentCount=6;return lockCube(args[0],args[1],args[2],args[3],static_cast<const RECT*>(pointer(args[4])),args[5]);}
        if(method==20){*argumentCount=3;uint32_t subresource=args[1]*32+args[2];copyLockBack(args[0],subresource);HRESULT status=texture->UnlockRect(static_cast<D3DCUBEMAP_FACES>(args[1]),args[2]);releaseLock(args[0],subresource);return status;}}
    if(kind==5){auto surface=static_cast<IDirect3DSurface9*>(object);
        if(method==12){*argumentCount=2;auto desc=static_cast<D3DSURFACE_DESC*>(pointer(args[1]));HRESULT status=surface->GetDesc(desc);if(SUCCEEDED(status))describeOriginal(args[0],desc);return status;}
        if(method==13){*argumentCount=4;return lockSurface(args[0],args[1],static_cast<const RECT*>(pointer(args[2])),args[3]);}
        if(method==14){*argumentCount=1;copyLockBack(args[0],0);HRESULT status=surface->UnlockRect();releaseLock(args[0],0);return status;}}
    if(kind==6||kind==7){
        if(method==11){*argumentCount=5;return kind==6?lockBuffer<IDirect3DVertexBuffer9,D3DVERTEXBUFFER_DESC>(args[0],args[1],args[2],args[3],args[4]):lockBuffer<IDirect3DIndexBuffer9,D3DINDEXBUFFER_DESC>(args[0],args[1],args[2],args[3],args[4]);}
        if(method==12){*argumentCount=1;copyLockBack(args[0],0);HRESULT status=kind==6?static_cast<IDirect3DVertexBuffer9*>(object)->Unlock():static_cast<IDirect3DIndexBuffer9*>(object)->Unlock();releaseLock(args[0],0);return status;}}
    if(kind==12 && method==7){*argumentCount=4;auto query=static_cast<IDirect3DQuery9*>(object);
        return query->GetData(pointer(args[1]),static_cast<DWORD>(args[2]),static_cast<DWORD>(args[3]));}
    if(kind==14){auto texture=static_cast<IDirect3DVolumeTexture9*>(object);
        if(method==18){*argumentCount=3;IDirect3DVolume9* volume=nullptr;HRESULT status=texture->GetVolumeLevel(args[1],&volume);uint32_t address=SUCCEEDED(status)?wrap(volume,Kind::Volume):0;if(address)attachTextureSurface(args[0],address);if(args[2])write(args[2],address);return status;}
        if(method==19){*argumentCount=5;return lockVolumeTexture(args[0],args[1],args[2],static_cast<const D3DBOX*>(pointer(args[3])),args[4]);}
        if(method==20){*argumentCount=2;copyLockBack(args[0],args[1]);HRESULT status=texture->UnlockBox(args[1]);releaseLock(args[0],args[1]);return status;}}
    if(kind==15){auto volume=static_cast<IDirect3DVolume9*>(object);
        if(method==7){*argumentCount=3;if(args[2])write(args[2],0);return E_NOINTERFACE;}
        if(method==9){*argumentCount=4;return lockVolume(args[0],args[1],static_cast<const D3DBOX*>(pointer(args[2])),args[3]);}
        if(method==10){*argumentCount=1;copyLockBack(args[0],0);HRESULT status=volume->UnlockBox();releaseLock(args[0],0);return status;}}
#include "d3d9_resource_methods.inc"
    throw std::runtime_error("D3D9 guest method pending: kind="+std::to_string(kind)+" slot="+std::to_string(method));
}
