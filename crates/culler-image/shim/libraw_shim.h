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
  int64_t captured_unix;
  float as_shot_mul[4];
} shim_info;

// On success *out owns the open file and must be given to shim_close.
int shim_open(const char *path, shim_raw **out, shim_info *info);
void shim_close(shim_raw *raw);

// On success *data points to JPEG bytes owned by `raw`, valid until its next call.
int shim_thumb_jpeg(shim_raw *raw, int index, const uint8_t **data, size_t *len);

// Develops the image and gives its size. shim_decode_copy then writes
// width * height * channels samples to `dst` and frees the developed image.
int shim_decode(shim_raw *raw, int half, uint32_t *width, uint32_t *height,
                uint32_t *channels);
int shim_decode_copy(shim_raw *raw, uint16_t *dst, size_t row_bytes);

// Writes the sizes and field offsets of the structs above, in the order that the
// test in src/raw.rs lists them, and returns how many there are.
size_t shim_layout(size_t *out);

// Static text describing an error code.
const char *shim_error_text(int code);

#ifdef __cplusplus
}
#endif
