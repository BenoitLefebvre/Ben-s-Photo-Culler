// A plain C interface over LibRaw, so that Rust never depends on LibRaw's own
// struct layouts. The structs here are mirrored in src/raw.rs.
//
// Functions returning int give 0 on success or a LibRaw error code. No C++
// exception leaves these functions.
#pragma once

#include <stddef.h>
#include <stdint.h>

#define SHIM_MAX_THUMBS 8

#ifdef __cplusplus
extern "C" {
#endif

typedef struct shim_raw shim_raw;

typedef struct {
  uint32_t width;
  uint32_t height;
  int32_t is_jpeg;
} shim_thumb;

typedef struct {
  uint32_t width;
  uint32_t height;
  int32_t flip; // LibRaw's code, not EXIF
  int32_t thumb_count;
  shim_thumb thumbs[SHIM_MAX_THUMBS];
  char make[64];
  char model[64];
  char lens[128];
  float iso;
  float shutter;
  float aperture;
  float focal;
  int64_t captured_unix; // the camera's clock reading, as if it were UTC
  float as_shot_mul[4];
  float cam_xyz[3][3]; // XYZ to the sensor's colors; zeros if unknown
  int32_t adobe_rgb;   // previews are in Adobe RGB
  // The part of the image that the camera calls the photo, within `width` and
  // `height`. The whole image if the file does not say.
  uint32_t frame_left;
  uint32_t frame_top;
  uint32_t frame_width;
  uint32_t frame_height;
  int32_t monochrome; // the sensor has no color filters
  // The stored sensor data, with the parts that see no light.
  uint32_t raw_width;
  uint32_t raw_height;
} shim_info;

// On success *out owns the open file and must be given to shim_close.
int shim_open(const char *path, shim_raw **out, shim_info *info);
void shim_close(shim_raw *raw);

// The XMP packet stored in the file, owned by `raw`. *len is 0 if there is none.
int shim_xmp(shim_raw *raw, const uint8_t **data, size_t *len);

// On success *data points to JPEG bytes owned by `raw`, valid until its next call.
int shim_thumb_jpeg(shim_raw *raw, int index, const uint8_t **data, size_t *len);

// Develops the image and gives its size. shim_decode_copy then writes
// width * height * channels samples to `dst` and frees the developed image.
int shim_decode(shim_raw *raw, int half, uint32_t *width, uint32_t *height,
                uint32_t *channels);
int shim_decode_copy(shim_raw *raw, uint16_t *dst, size_t row_bytes);

// The same for some rows only, always with 3 channels, and as often as needed.
// shim_decode_free then frees the developed image.
int shim_decode_rows(shim_raw *raw, uint32_t top, uint32_t rows, uint16_t *dst);
void shim_decode_free(shim_raw *raw);

// Reads the sensor data and closes the file. What is about sensor data works as
// often as needed after that, and nothing else does.
int shim_keep(shim_raw *raw);

// Reads the sensor data of the photo's frame from `left` and `top` on, which must
// be even, averaged over squares of `by` x `by` pixels; `by` must be even.
// `width` and `height` are the most to give and become what there is.
// shim_sensor_copy then writes
// width * height * 3 samples to `dst`: the sensor's own red, green and blue, with
// black at 2000 and the level at which it is full at 62000.
//
// If `multipliers` are given, the white balance for red, green and blue, every
// square of 2 x 2 sensor pixels is made neutral before averaging as far as it is
// between `nearly_full` and 1: its balanced colors come down to `limit`.
int shim_sensor(shim_raw *raw, int by, uint32_t left, uint32_t top, uint32_t *width,
                uint32_t *height);
int shim_sensor_copy(shim_raw *raw, const float *multipliers, float limit, float nearly_full,
                     uint16_t *dst);

// Writes width * height * 3 samples to `dst`, one pixel for each of the sensor's
// in a part of the photo's frame, on the same levels. The two colors that each
// pixel lacks are interpolated. `multipliers` are the white balance for red,
// green and blue, all above 0.
int shim_sensor_part(shim_raw *raw, const float *multipliers, uint32_t left, uint32_t top,
                     uint32_t width, uint32_t height, uint16_t *dst);

// Writes what each pixel of the sensor measured to `dst`, width * height numbers:
// 0 is black and 1 full, times the multiplier of its color. The place is counted
// from the corner of the photo's frame and can reach past its edges, where pixels
// from as far inside follow. `colors` gets the colors of the first two pixels of
// the first row, then of the second: 0 red, 1 green, 2 blue.
int shim_levels(shim_raw *raw, const float *multipliers, int32_t left, int32_t top, uint32_t width,
                uint32_t height, float *dst, uint8_t *colors);

// Develops every pixel of the photo's frame in the sensor's own colors, with
// LibRaw's `quality`: 0 is quick, 3 its usual one. Colors are balanced with
// `multipliers`, for red, green and blue, only while they are filled in. Only for
// measuring.
// shim_every_pixel_copy then writes width * height * 3 samples to `dst` as
// shim_sensor_copy does, but nothing is below black, and frees the image.
int shim_every_pixel(shim_raw *raw, int quality, const float *multipliers, uint32_t *width,
                     uint32_t *height);
int shim_every_pixel_copy(shim_raw *raw, const float *multipliers, uint16_t *dst);

// Writes the sizes and field offsets of the structs above, in the order that the
// test in src/raw.rs lists them, and returns how many there are.
size_t shim_layout(size_t *out);

// Static text describing an error code.
const char *shim_error_text(int code);

#ifdef __cplusplus
}
#endif
