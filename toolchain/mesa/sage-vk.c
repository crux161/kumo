/* SPDX-License-Identifier: MIT */
/*J983_r50_001*/
/* PLAN/031 S1 (RATIFIED 2026-12-05): SAGE's own Vulkan test on Mali, in the GPU slot.
 *
 * SAGE's `sage_gpu_test` (its object from SAGE's CMake build with the published NIMBUS SDK, `main`
 * renamed `sage_gpu_test_main`) runs unchanged inside the session's callback. It renders its pong
 * scene with the Ink software rasterizer and then through SAGE's Vulkan RHI, and checks the two
 * agree within 1 LSB per channel. SAGE's repository is only read (D6); three link-time wraps make
 * the GPU slot look like the platform SAGE's contract describes:
 * - `sage_gpu_device_create`: a Vulkan request with no host hook gets panvk's static
 *   `vk_icdGetInstanceProcAddr` (contract R12), the one thing SAGE's KUMO platform will supply;
 * - `sage_gpu_texture_readback_rgba8`: the Vulkan device's 160x90 pong frame is kept, so
 *   SAGE_S1_PRESENT_MAIN can hold it on HDMI (S1b);
 * - `printf`/`fprintf`/`vfprintf`/`puts`/`fputs`/`fwrite` on stdout/stderr: the GPU slot has
 *   no console stream, so SAGE's lines go to the kernel log, whole lines, unchanged.
 * The render path's calls are wrapped too, only to name a refusal on the Vulkan device
 * (`SAGE-S1 refusal: <call> returned <SageResult>`); results pass through unchanged.
 * — TEAL */
#include "kumo_kmod.h"
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <vulkan/vulkan_core.h>
#include "sage/sage_gpu.h"

PFN_vkVoidFunction vk_icdGetInstanceProcAddr(VkInstance instance, const char *name);
bool panvk_kumo_offer_device(struct pan_kmod_dev *kmod);
extern void kumo_metal_log(const char *line);
extern unsigned kumo_metal_proof(void);
unsigned kumo_metal_cases(const struct kumo_gpu_api *api);
int sage_gpu_test_main(void);

/* sage_gpu_test's scene (its `main`: 160x90). */
#define SAGE_W 160u
#define SAGE_H 90u

/* ---- SAGE's output, line by line, into the kernel log ---------------------------------- */
static char pending[256];
static size_t pending_len;
static unsigned sage_lines;

static void flush_line(void)
{
    pending[pending_len] = 0;
    kumo_metal_log(pending);
    pending_len = 0;
    ++sage_lines;
}

static void emit(const char *text, size_t len)
{
    for (size_t i = 0; i < len; ++i) {
        if (text[i] == '\n' || pending_len == sizeof pending - 1) {
            flush_line();
            if (text[i] == '\n')
                continue;
        }
        pending[pending_len++] = text[i];
    }
}

static int emit_format(const char *format, va_list ap)
{
    char text[512];
    const int n = vsnprintf(text, sizeof text, format, ap);
    if (n > 0)
        emit(text, (size_t)n < sizeof text ? (size_t)n : sizeof text - 1);
    return n;
}

static bool console(FILE *stream)
{
    return stream == stdout || stream == stderr;
}

int __real_vfprintf(FILE *stream, const char *format, va_list ap);
int __real_fputs(const char *text, FILE *stream);
size_t __real_fwrite(const void *data, size_t size, size_t count, FILE *stream);

int __wrap_vfprintf(FILE *stream, const char *format, va_list ap)
{
    return console(stream) ? emit_format(format, ap) : __real_vfprintf(stream, format, ap);
}

int __wrap_printf(const char *format, ...)
{
    va_list ap;
    va_start(ap, format);
    const int n = emit_format(format, ap);
    va_end(ap);
    return n;
}

int __wrap_fprintf(FILE *stream, const char *format, ...)
{
    va_list ap;
    va_start(ap, format);
    const int n = __wrap_vfprintf(stream, format, ap);
    va_end(ap);
    return n;
}

int __wrap_puts(const char *text)
{
    emit(text, strlen(text));
    emit("\n", 1);
    return 1;
}

int __wrap_fputs(const char *text, FILE *stream)
{
    if (!console(stream))
        return __real_fputs(text, stream);
    emit(text, strlen(text));
    return 1;
}

size_t __wrap_fwrite(const void *data, size_t size, size_t count, FILE *stream)
{
    if (!console(stream))
        return __real_fwrite(data, size, count, stream);
    emit(data, size * count);
    return count;
}

static void say(const char *format, ...)
{
    char line[240];
    va_list ap;
    va_start(ap, format);
    vsnprintf(line, sizeof line, format, ap);
    va_end(ap);
    kumo_metal_log(line);
}

/* ---- The link wraps these three; KUMO's panvk must never reach them. Each still refuses. -- */
static unsigned drm_calls;
int __real_drmIoctl(int fd, unsigned long request, void *arg);
int __wrap_drmIoctl(int fd, unsigned long request, void *arg);
int __wrap_drmIoctl(int fd, unsigned long request, void *arg)
{
    ++drm_calls;
    return __real_drmIoctl(fd, request, arg);
}
struct _drmDevice;
int __real_drmGetDevices2(uint32_t flags, struct _drmDevice *devices[], int max_devices);
int __wrap_drmGetDevices2(uint32_t flags, struct _drmDevice *devices[], int max_devices);
int __wrap_drmGetDevices2(uint32_t flags, struct _drmDevice *devices[], int max_devices)
{
    ++drm_calls;
    return __real_drmGetDevices2(flags, devices, max_devices);
}
int __real_drmSyncobjCreate(int fd, uint32_t flags, uint32_t *handle);
int __wrap_drmSyncobjCreate(int fd, uint32_t flags, uint32_t *handle);
int __wrap_drmSyncobjCreate(int fd, uint32_t flags, uint32_t *handle)
{
    ++drm_calls;
    return __real_drmSyncobjCreate(fd, flags, handle);
}

/* ---- The host hook SAGE's KUMO platform will supply (contract R12) ---------------------- */
/* A refused vkAllocateMemory is named with its size, type and VkResult; SAGE's own
 * SageResult (NOMEM) says only that one was refused. Live allocations are counted so the
 * line also says what SAGE held at the time. */
static PFN_vkGetDeviceProcAddr real_device_proc;
static PFN_vkAllocateMemory real_allocate;
static PFN_vkFreeMemory real_free;
static unsigned live_allocations;
static VkDeviceSize live_bytes;

static VKAPI_ATTR VkResult VKAPI_CALL traced_allocate(VkDevice device, const VkMemoryAllocateInfo *info,
                                                      const VkAllocationCallbacks *callbacks, VkDeviceMemory *memory)
{
    const VkResult result = real_allocate(device, info, callbacks, memory);
    if (result == VK_SUCCESS) {
        ++live_allocations;
        live_bytes += info->allocationSize;
    } else {
        say("SAGE-S1 refusal: vkAllocateMemory(%llu bytes, type %u) returned %d with %u allocation(s) of %llu "
            "bytes live",
            (unsigned long long)info->allocationSize, info->memoryTypeIndex, (int)result, live_allocations,
            (unsigned long long)live_bytes);
    }
    return result;
}

static VKAPI_ATTR void VKAPI_CALL traced_free(VkDevice device, VkDeviceMemory memory,
                                              const VkAllocationCallbacks *callbacks)
{
    if (memory != VK_NULL_HANDLE && live_allocations)
        --live_allocations;
    real_free(device, memory, callbacks);
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL traced_device_proc(VkDevice device, const char *name)
{
    const PFN_vkVoidFunction function = real_device_proc(device, name);
    if (function && !strcmp(name, "vkAllocateMemory")) {
        real_allocate = (PFN_vkAllocateMemory)function;
        return (PFN_vkVoidFunction)traced_allocate;
    }
    if (function && !strcmp(name, "vkFreeMemory")) {
        real_free = (PFN_vkFreeMemory)function;
        return (PFN_vkVoidFunction)traced_free;
    }
    return function;
}

static SageGpuProcAddress icd_proc(void *user, void *instance, const char *name)
{
    (void)user;
    const PFN_vkVoidFunction function = vk_icdGetInstanceProcAddr((VkInstance)instance, name);
    if (function && !strcmp(name, "vkGetDeviceProcAddr")) {
        real_device_proc = (PFN_vkGetDeviceProcAddr)function;
        return (SageGpuProcAddress)traced_device_proc;
    }
    return (SageGpuProcAddress)function;
}

SageGpuDevice *__real_sage_gpu_device_create(const SageGpuDeviceConfig *config);
static SageGpuDevice *vulkan_device;
static unsigned hooked, vulkan_devices;

SageGpuDevice *__wrap_sage_gpu_device_create(const SageGpuDeviceConfig *config)
{
    if (!config || config->preferred_backend != SAGE_GPU_BACKEND_VULKAN || config->host.get_vk_proc_addr)
        return __real_sage_gpu_device_create(config);
    SageGpuDeviceConfig hooked_config = *config;
    hooked_config.host.get_vk_proc_addr = icd_proc;
    ++hooked;
    SageGpuDevice *device = __real_sage_gpu_device_create(&hooked_config);
    if (device) {
        vulkan_device = device;
        ++vulkan_devices;
    }
    return device;
}

/* ---- SAGE's render path on the Vulkan device: any refusal is named in the log ----------- */
static void refused(const char *name, SageResult result)
{
    char line[160];
    snprintf(line, sizeof line, "SAGE-S1 refusal: %s returned %d on the Vulkan device", name, (int)result);
    kumo_metal_log(line);
}

#define SAGE_TRACE(name, params, args)                                                                  \
    SageResult __real_##name params;                                                                    \
    SageResult __wrap_##name params;                                                                    \
    SageResult __wrap_##name params                                                                     \
    {                                                                                                   \
        const SageResult result = __real_##name args;                                                   \
        if (result != SAGE_OK && device && device == vulkan_device)                                     \
            refused(#name, result);                                                                     \
        return result;                                                                                  \
    }
SAGE_TRACE(sage_gpu_texture_create, (SageGpuDevice * device, const SageGpuTextureDesc *desc, SageGpuTexture *out),
           (device, desc, out))
SAGE_TRACE(sage_gpu_shader_create, (SageGpuDevice * device, const SageGpuShaderDesc *desc, SageGpuShader *out),
           (device, desc, out))
SAGE_TRACE(sage_gpu_render_pass_create,
           (SageGpuDevice * device, const SageGpuRenderPassDesc *desc, SageGpuRenderPass *out), (device, desc, out))
SAGE_TRACE(sage_gpu_graphics_pipeline_create,
           (SageGpuDevice * device, const SageGpuGraphicsPipelineDesc *desc, SageGpuPipeline *out),
           (device, desc, out))
SAGE_TRACE(sage_gpu_frame_begin, (SageGpuDevice * device), (device))
SAGE_TRACE(sage_gpu_cmd_begin_render_pass, (SageGpuDevice * device, const SageGpuRenderPassBegin *begin),
           (device, begin))
SAGE_TRACE(sage_gpu_cmd_bind_pipeline, (SageGpuDevice * device, SageGpuPipeline pipeline), (device, pipeline))
SAGE_TRACE(sage_gpu_cmd_push_constants, (SageGpuDevice * device, const void *data, uint32_t size),
           (device, data, size))
SAGE_TRACE(sage_gpu_cmd_draw,
           (SageGpuDevice * device, uint32_t vertices, uint32_t instances, uint32_t first, uint32_t first_instance),
           (device, vertices, instances, first, first_instance))
SAGE_TRACE(sage_gpu_cmd_end_render_pass, (SageGpuDevice * device), (device))
SAGE_TRACE(sage_gpu_frame_end, (SageGpuDevice * device), (device))

/* ---- The Vulkan pong frame, kept for HDMI ------------------------------------------------ */
SageResult __real_sage_gpu_texture_readback_rgba8(SageGpuDevice *device, SageGpuTexture texture, uint8_t *out,
                                                  int32_t stride_bytes);
static uint8_t frame[SAGE_W * SAGE_H * 4u];
static unsigned frames_kept;

SageResult __wrap_sage_gpu_texture_readback_rgba8(SageGpuDevice *device, SageGpuTexture texture, uint8_t *out,
                                                  int32_t stride_bytes)
{
    const SageResult result = __real_sage_gpu_texture_readback_rgba8(device, texture, out, stride_bytes);
    if (result != SAGE_OK && device && device == vulkan_device)
        refused("sage_gpu_texture_readback_rgba8", result);
    if (result == SAGE_OK && device && device == vulkan_device && stride_bytes == (int32_t)(SAGE_W * 4u)) {
        memcpy(frame, out, sizeof frame);
        ++frames_kept;
    }
    return result;
}

/* The session calls a BO allocation makes; a refusal is named with its status, so a Vulkan
 * refusal can be told apart from the native session's. */
static struct kumo_gpu_api tracked;
static uint32_t (*real_buffer_create)(void *, uint64_t, uint32_t, struct kumo_gpu_buffer_info *);
static uint32_t (*real_buffer_map)(void *, uint32_t, void **);
static uint32_t (*real_vm_bind)(void *, const struct kumo_gpu_vm_binding *);
static unsigned session_buffers;

static uint32_t traced_buffer_create(void *context, uint64_t bytes, uint32_t flags, struct kumo_gpu_buffer_info *out)
{
    const uint32_t status = real_buffer_create(context, bytes, flags, out);
    if (status)
        say("SAGE-S1 refusal: session buffer_create(%llu bytes, flags 0x%x) returned %u after %u buffer(s)",
            (unsigned long long)bytes, flags, status, session_buffers);
    else
        ++session_buffers;
    return status;
}

static uint32_t traced_buffer_map(void *context, uint32_t id, void **out)
{
    const uint32_t status = real_buffer_map(context, id, out);
    if (status)
        say("SAGE-S1 refusal: session buffer_map(buffer %u) returned %u", id, status);
    return status;
}

static uint32_t traced_vm_bind(void *context, const struct kumo_gpu_vm_binding *binding)
{
    const uint32_t status = real_vm_bind(context, binding);
    if (status)
        say("SAGE-S1 refusal: session vm_bind(buffer %u at 0x%llx, %llu bytes) returned %u", binding->buffer,
            (unsigned long long)binding->va, (unsigned long long)binding->bytes, status);
    return status;
}

static uint32_t (*real_buffer_destroy)(void *, uint32_t);
static uint32_t (*real_vm_unbind)(void *, uint32_t, uint64_t, uint64_t);
static uint32_t (*real_device_close)(void *);
static uint32_t (*real_native)(void *, const struct kumo_gpu_native_request *, struct kumo_gpu_native_reply *);
static unsigned native_refusals;

static uint32_t traced_buffer_destroy(void *context, uint32_t id)
{
    const uint32_t status = real_buffer_destroy(context, id);
    if (status)
        say("SAGE-S1 refusal: session buffer_destroy(buffer %u) returned %u", id, status);
    return status;
}

static uint32_t traced_vm_unbind(void *context, uint32_t vm, uint64_t va, uint64_t bytes)
{
    const uint32_t status = real_vm_unbind(context, vm, va, bytes);
    if (status)
        say("SAGE-S1 refusal: session vm_unbind(0x%llx, %llu bytes) returned %u", (unsigned long long)va,
            (unsigned long long)bytes, status);
    return status;
}

/* The kmod closes the device when panvk destroys it, and also when it poisons it
 * (native-device.c poison()), so a poisoned run logs this line twice. */
static uint32_t traced_device_close(void *context)
{
    say("SAGE-S1 close: the kmod closed the session device after %u buffer(s)", session_buffers);
    return real_device_close(context);
}

static uint32_t traced_native(void *context, const struct kumo_gpu_native_request *request,
                              struct kumo_gpu_native_reply *out)
{
    const uint32_t status = real_native(context, request, out);
    if (status && native_refusals++ < 8)
        say("SAGE-S1 refusal: session native(operation %u, id %llu) returned %u", request->operation,
            (unsigned long long)request->id, status);
    return status;
}

static int sage_status = -1;

unsigned kumo_metal_cases(const struct kumo_gpu_api *api)
{
    tracked = *api;
    real_buffer_create = api->buffer_create;
    real_buffer_map = api->buffer_map;
    real_vm_bind = api->vm_bind;
    tracked.buffer_create = traced_buffer_create;
    tracked.buffer_map = traced_buffer_map;
    tracked.vm_bind = traced_vm_bind;
    real_buffer_destroy = api->buffer_destroy;
    real_vm_unbind = api->vm_unbind;
    real_device_close = api->device_close;
    real_native = api->native;
    tracked.buffer_destroy = traced_buffer_destroy;
    tracked.vm_unbind = traced_vm_unbind;
    tracked.device_close = traced_device_close;
    tracked.native = traced_native;
    struct pan_kmod_dev *kmod = pan_kmod_kumo_dev_create(&tracked, NULL);
    if (!kmod)
        return 2;
    if (!panvk_kumo_offer_device(kmod)) {
        pan_kmod_dev_destroy(kmod);
        return 3;
    }
    say("SAGE-S1 device: the session's Mali offered to panvk; SAGE's sage_gpu_test runs unchanged");
    sage_status = sage_gpu_test_main();
    if (pending_len)
        flush_line();
    say("SAGE-S1 result: sage_gpu_test returned %d; %u Vulkan request(s) hooked, %u Vulkan device(s) created, "
        "%u Vulkan frame(s) kept, %u DRM call(s), %u SAGE line(s) logged", sage_status, hooked, vulkan_devices,
        frames_kept, drm_calls, sage_lines);
    if (hooked != 1 || vulkan_devices != 1 || frames_kept != 1 || drm_calls != 0)
        return 10;
    return sage_status == 0 ? 0 : 11;
}

#ifdef SAGE_S1_MAIN
int main(void)
{
    kumo_metal_log("SAGE-S1 metal begin: SAGE's Vulkan RHI on Mali through panvk, Ink parity checked by SAGE");
    const unsigned failed = kumo_metal_proof();
    if (failed) {
        say("SAGE-S1 metal FAILED at case %u", failed);
        return 1;
    }
    kumo_metal_log("SAGE-S1 metal green: SAGE's sage_gpu_test passed on Mali, its Vulkan pong frame within 1 LSB of "
                   "its Ink render, and clean teardown");
    return 0;
}
#endif

#ifdef SAGE_S1_PRESENT_MAIN
/* S1b: the same run, then SAGE's Vulkan frame scaled 7/5 (160x90 -> 224x126, nearest) and centred
 * in view 1 (256x128) over the frame's own corner colour, held on HDMI like VK4-b. The view takes
 * packed RGBA8 words (the bytes as SAGE read them back); the runtime writes them top-down as
 * XRGB8888. */
extern unsigned kumo_metal_view_proof(uint32_t proof);
extern unsigned kumo_metal_view_take(void);
extern unsigned kumo_metal_view_present(const uint32_t *pixels, uint32_t width, uint32_t height);
#define VIEW_W 256u
#define VIEW_H 128u
#define SCALED_W (SAGE_W * 7u / 5u)
#define SCALED_H (SAGE_H * 7u / 5u)
static uint32_t view[VIEW_W * VIEW_H];

int main(void)
{
    kumo_metal_log("SAGE-S1b metal present begin: SAGE's Vulkan pong frame from Mali, scaled into view 1 on HDMI");
    unsigned failed = kumo_metal_view_proof(3);
    if (!failed)
        failed = kumo_metal_view_take();
    if (failed) {
        say("SAGE-S1b metal present FAILED at lane step %u", failed);
        return 1;
    }
    failed = kumo_metal_proof();
    if (failed) {
        say("SAGE-S1b metal present FAILED at case %u", failed);
        return 1;
    }
    if (frames_kept == 0) {
        kumo_metal_log("SAGE-S1b metal present FAILED: no Vulkan frame was kept");
        return 1;
    }
    const uint32_t x0 = (VIEW_W - SCALED_W) / 2u, y0 = (VIEW_H - SCALED_H) / 2u;
    uint32_t clear;
    memcpy(&clear, frame, sizeof clear);
    uint64_t sum = 0;
    for (uint32_t y = 0; y < VIEW_H; ++y)
        for (uint32_t x = 0; x < VIEW_W; ++x) {
            uint32_t pixel = clear;
            if (x >= x0 && x < x0 + SCALED_W && y >= y0 && y < y0 + SCALED_H) {
                memcpy(&pixel, frame + 4u * (((y - y0) * 5u / 7u) * SAGE_W + (x - x0) * 5u / 7u), sizeof pixel);
            }
            view[y * VIEW_W + x] = pixel;
            sum += pixel;
        }
    say("SAGE-S1b frame: %ux%u Vulkan pong frame scaled to %ux%u at (%u,%u) in view 1; RGBA8 word sum 0x%llx", SAGE_W,
        SAGE_H, SCALED_W, SCALED_H, x0, y0, (unsigned long long)sum);
    failed = kumo_metal_view_present(view, VIEW_W, VIEW_H);
    if (failed) {
        say("SAGE-S1b metal present FAILED at present step %u", failed);
        return 1;
    }
    kumo_metal_log("SAGE-S1b metal present green: SAGE's Vulkan pong frame from Mali was held in view 1 on HDMI and "
                   "every present was accepted");
    return 0;
}
#endif
