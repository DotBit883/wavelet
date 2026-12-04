/*
 * The smallest "shell" agl-compositor accepts.
 *
 * The compositor keeps every app behind a black layer until one client claims
 * the agl_shell interface, gives each screen a background and says it is ready.
 * This does that, with the boot screen as the background so it stays up until
 * Wavelet covers it, and then stays connected: the compositor resets itself if
 * its shell goes away.
 */
#define _GNU_SOURCE
#include <png.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>

#include "agl-shell-client-protocol.h"
#include "xdg-shell-client-protocol.h"

#define MAX_SCREENS 4
#define PICTURE "/usr/share/wavelet-shell/symbol.png"

struct screen {
	struct wl_output *output;
	struct wl_surface *surface;
	struct xdg_surface *xdg_surface;
	struct xdg_toplevel *toplevel;
	int width, height;
	int drawn;
};

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm_base;
static struct agl_shell *shell;
static struct screen screens[MAX_SCREENS];
static int screen_count;
static int bound; /* 1: we are the shell, -1: another client is */

static void fail(const char *what)
{
	fprintf(stderr, "wavelet-shell: %s\n", what);
	exit(EXIT_FAILURE);
}

static void ping(void *data, struct xdg_wm_base *base, uint32_t serial)
{
	xdg_wm_base_pong(base, serial);
}

static const struct xdg_wm_base_listener wm_base_listener = { .ping = ping };

static void bound_ok(void *data, struct agl_shell *agl_shell)
{
	bound = 1;
}

static void bound_fail(void *data, struct agl_shell *agl_shell)
{
	bound = -1;
}

static const struct agl_shell_listener shell_listener = {
	.bound_ok = bound_ok,
	.bound_fail = bound_fail,
};

static void global(void *data, struct wl_registry *registry, uint32_t name,
		   const char *interface, uint32_t version)
{
	if (!strcmp(interface, wl_compositor_interface.name)) {
		compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 1);
	} else if (!strcmp(interface, wl_shm_interface.name)) {
		shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
	} else if (!strcmp(interface, xdg_wm_base_interface.name)) {
		wm_base = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
		xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
	} else if (!strcmp(interface, wl_output_interface.name) && screen_count < MAX_SCREENS) {
		screens[screen_count++].output =
			wl_registry_bind(registry, name, &wl_output_interface, 1);
	} else if (!strcmp(interface, agl_shell_interface.name) && version >= 2) {
		/* Version 2 is the first to say whether the claim worked. */
		shell = wl_registry_bind(registry, name, &agl_shell_interface, 2);
		agl_shell_add_listener(shell, &shell_listener, NULL);
	}
}

static void global_remove(void *data, struct wl_registry *registry, uint32_t name)
{
}

static const struct wl_registry_listener registry_listener = {
	.global = global,
	.global_remove = global_remove,
};

/* Centres the symbol on black, whatever the size of the screen. */
static void paint(uint32_t *pixels, int width, int height)
{
	png_image image = { .version = PNG_IMAGE_VERSION };
	uint32_t *picture = NULL;

	for (int i = 0; i < width * height; i++)
		pixels[i] = 0xff000000;
	if (!png_image_begin_read_from_file(&image, getenv("WAVELET_BOOT_SCREEN")
						    ? getenv("WAVELET_BOOT_SCREEN") : PICTURE))
		return;
	image.format = PNG_FORMAT_BGRA; /* ARGB8888 on a little-endian machine */
	picture = malloc(PNG_IMAGE_SIZE(image));
	if (picture && png_image_finish_read(&image, NULL, picture, 0, NULL)) {
		int left = (width - (int)image.width) / 2;
		int top = (height - (int)image.height) / 2;

		for (int y = 0; y < (int)image.height; y++)
			for (int x = 0; x < (int)image.width; x++)
				if (x + left >= 0 && x + left < width && y + top >= 0 && y + top < height)
				{
					/* Blend onto black: scale each colour by the alpha. */
					uint32_t p = picture[y * image.width + x];
					uint32_t a = p >> 24;
					uint32_t r = ((p >> 16) & 0xff) * a / 255;
					uint32_t g = ((p >> 8) & 0xff) * a / 255;
					uint32_t b = (p & 0xff) * a / 255;

					pixels[(y + top) * width + x + left] =
						0xff000000 | r << 16 | g << 8 | b;
				}
	}
	png_image_free(&image);
	free(picture);
}

static struct wl_buffer *background_buffer(int width, int height)
{
	int stride = width * 4;
	int size = stride * height;
	int fd = memfd_create("wavelet-shell", MFD_CLOEXEC);

	if (fd < 0 || ftruncate(fd, size) < 0)
		fail("cannot allocate the background");
	uint32_t *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (pixels == MAP_FAILED)
		fail("cannot map the background");
	paint(pixels, width, height);
	munmap(pixels, size);
	struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(
		pool, 0, width, height, stride, WL_SHM_FORMAT_XRGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	return buffer;
}

static void toplevel_configure(void *data, struct xdg_toplevel *toplevel,
			       int32_t width, int32_t height, struct wl_array *states)
{
	struct screen *screen = data;

	if (width > 0 && height > 0) {
		screen->width = width;
		screen->height = height;
	}
}

static void toplevel_close(void *data, struct xdg_toplevel *toplevel)
{
}

static const struct xdg_toplevel_listener toplevel_listener = {
	.configure = toplevel_configure,
	.close = toplevel_close,
};

static void surface_configure(void *data, struct xdg_surface *xdg_surface, uint32_t serial)
{
	struct screen *screen = data;

	xdg_surface_ack_configure(xdg_surface, serial);
	if (screen->drawn || !screen->width)
		return;
	wl_surface_attach(screen->surface,
			  background_buffer(screen->width, screen->height), 0, 0);
	wl_surface_damage(screen->surface, 0, 0, screen->width, screen->height);
	wl_surface_commit(screen->surface);
	screen->drawn = 1;
}

static const struct xdg_surface_listener surface_listener = {
	.configure = surface_configure,
};

static int all_drawn(void)
{
	for (int i = 0; i < screen_count; i++)
		if (!screens[i].drawn)
			return 0;
	return 1;
}

int main(void)
{
	struct wl_display *display = wl_display_connect(NULL);

	if (!display)
		fail("cannot reach the compositor");
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);

	if (!compositor || !shm || !wm_base || !shell || !screen_count)
		fail("the compositor lacks something needed, or has no screen");
	while (!bound)
		if (wl_display_dispatch(display) < 0)
			fail("lost the compositor");
	if (bound < 0)
		fail("another shell is already running");

	for (int i = 0; i < screen_count; i++) {
		struct screen *screen = &screens[i];

		screen->surface = wl_compositor_create_surface(compositor);
		screen->xdg_surface = xdg_wm_base_get_xdg_surface(wm_base, screen->surface);
		xdg_surface_add_listener(screen->xdg_surface, &surface_listener, screen);
		screen->toplevel = xdg_surface_get_toplevel(screen->xdg_surface);
		xdg_toplevel_add_listener(screen->toplevel, &toplevel_listener, screen);
		xdg_toplevel_set_app_id(screen->toplevel, "wavelet-shell");
		/*
		 * The compositor only learns of a window at its first commit, and
		 * crashes if asked to make an unknown one the background.
		 */
		wl_surface_commit(screen->surface);
		wl_display_roundtrip(display);
		agl_shell_set_background(shell, screen->surface, screen->output);
	}
	while (!all_drawn())
		if (wl_display_dispatch(display) < 0)
			fail("lost the compositor");

	agl_shell_ready(shell);
	wl_display_roundtrip(display);
	fprintf(stderr, "wavelet-shell: ready on %d screen(s)\n", screen_count);

	while (wl_display_dispatch(display) >= 0)
		;
	fail("lost the compositor");
}
