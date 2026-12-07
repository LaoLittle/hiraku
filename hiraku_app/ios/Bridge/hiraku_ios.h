#ifndef HIRAKU_IOS_H
#define HIRAKU_IOS_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct HirakuIosApp HirakuIosApp;
typedef void (*HirakuIosWakeFn)(void *ctx);

// Touch phases matching bevy::input::touch::TouchPhase
enum {
    HIRAKU_TOUCH_STARTED = 0,
    HIRAKU_TOUCH_MOVED = 1,
    HIRAKU_TOUCH_ENDED = 2,
    HIRAKU_TOUCH_CANCELED = 3,
};

// App lifecycle states matching bevy::window::AppLifecycle
enum {
    HIRAKU_LIFECYCLE_WILL_SUSPEND = 0,
    HIRAKU_LIFECYCLE_SUSPENDED = 1,
    HIRAKU_LIFECYCLE_WILL_RESUME = 2,
    HIRAKU_LIFECYCLE_RUNNING = 3,
};

HirakuIosApp *hiraku_ios_create(
    void *ui_view,
    void *ui_view_controller,
    uint32_t width_px,
    uint32_t height_px,
    float scale_factor,
    const char *data_dir_utf8,
    const char *hdp_path_utf8,
    void *wake_ctx,
    HirakuIosWakeFn wake_fn
);

bool hiraku_ios_tick(HirakuIosApp *app);

void hiraku_ios_resize(
    HirakuIosApp *app,
    uint32_t width_px,
    uint32_t height_px,
    float scale_factor
);

void hiraku_ios_touch(
    HirakuIosApp *app,
    uint64_t id,
    uint8_t phase,
    float x_logical,
    float y_logical
);

void hiraku_ios_set_focused(HirakuIosApp *app, bool focused);
void hiraku_ios_set_lifecycle(HirakuIosApp *app, uint8_t state);
void hiraku_ios_text_input(HirakuIosApp *app, const char *text_utf8);
void hiraku_ios_back(HirakuIosApp *app);
void hiraku_ios_destroy(HirakuIosApp *app);

#ifdef __cplusplus
}
#endif

#endif // HIRAKU_IOS_H
