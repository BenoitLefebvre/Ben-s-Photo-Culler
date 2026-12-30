#include "libraw_shim.h"

#include <libraw.h>

#include <cstring>
#include <memory>
#include <new>

static_assert(SHIM_MAX_THUMBS == LIBRAW_THUMBNAIL_MAXCOUNT, "thumbnail list size changed");

struct shim_raw {
  // Without the flag, LibRaw prints the path of every damaged file.
  LibRaw lib{LIBRAW_OPTIONS_NO_DATAERR_CALLBACK};
  bool unpacked = false;
};

namespace {

template <typename F> int guarded(F &&body) noexcept {
  try {
    return body();
  } catch (const std::bad_alloc &) {
    return LIBRAW_UNSUFFICIENT_MEMORY;
  } catch (...) {
    return LIBRAW_UNSPECIFIED_ERROR;
  }
}

template <size_t N> void copy_text(char (&dst)[N], const char *src) {
  strncpy(dst, src, N - 1);
  dst[N - 1] = '\0';
}

void fill_info(const libraw_data_t &data, shim_info &info) {
  info = {};
  info.width = data.sizes.width;
  info.height = data.sizes.height;
  info.flip = data.sizes.flip;

  const auto &list = data.thumbs_list;
  for (int i = 0; i < list.thumbcount && i < SHIM_MAX_THUMBS; i++) {
    const auto &item = list.thumblist[i];
    info.thumbs[i] = {item.twidth, item.theight,
                      item.tformat == LIBRAW_INTERNAL_THUMBNAIL_JPEG};
    info.thumb_count = i + 1;
  }

  copy_text(info.make, data.idata.make);
  copy_text(info.model, data.idata.model);
  copy_text(info.lens, data.lens.Lens[0] ? data.lens.Lens : data.lens.makernotes.Lens);
  info.iso = data.other.iso_speed;
  info.shutter = data.other.shutter;
  info.aperture = data.other.aperture;
  info.focal = data.other.focal_len;
  info.captured_unix = data.other.timestamp;
  for (int i = 0; i < 4; i++)
    info.as_shot_mul[i] = data.color.cam_mul[i];
}

} // namespace

int shim_open(const char *path, shim_raw **out, shim_info *info) {
  return guarded([&] {
    auto raw = std::make_unique<shim_raw>();
    if (int err = raw->lib.open_file(path))
      return err;
    fill_info(raw->lib.imgdata, *info);
    *out = raw.release();
    return 0;
  });
}

void shim_close(shim_raw *raw) {
  guarded([&] {
    delete raw;
    return 0;
  });
}

int shim_thumb_jpeg(shim_raw *raw, int index, const uint8_t **data, size_t *len) {
  return guarded([&] {
    if (int err = raw->lib.unpack_thumb_ex(index))
      return err;
    const auto &thumb = raw->lib.imgdata.thumbnail;
    if (thumb.tformat != LIBRAW_THUMBNAIL_JPEG || !thumb.thumb)
      return static_cast<int>(LIBRAW_UNSUPPORTED_THUMBNAIL);
    *data = reinterpret_cast<const uint8_t *>(thumb.thumb);
    *len = thumb.tlength;
    return 0;
  });
}

int shim_decode(shim_raw *raw, int half, uint32_t *width, uint32_t *height,
                uint32_t *channels) {
  return guarded([&]() -> int {
    auto &params = raw->lib.imgdata.params;
    params.gamm[0] = params.gamm[1] = 1;
    params.no_auto_bright = 1;
    params.output_bps = 16;
    params.use_camera_wb = 1;
    params.output_color = 1;
    params.user_flip = 0;
    params.half_size = half;

    if (!raw->unpacked) {
      // LibRaw fills damaged or missing sensor data with garbage and still
      // reports success; its error count is the only sign.
      const int errors_before = raw->lib.error_count();
      if (int err = raw->lib.unpack())
        return err;
      if (raw->lib.error_count() != errors_before)
        return static_cast<int>(LIBRAW_DATA_ERROR);
      raw->unpacked = true;
    }
    if (int err = raw->lib.dcraw_process())
      return err;
    int w, h, colors, bits;
    raw->lib.get_mem_image_format(&w, &h, &colors, &bits);
    *width = w;
    *height = h;
    *channels = colors;
    return 0;
  });
}

int shim_decode_copy(shim_raw *raw, uint16_t *dst, size_t row_bytes) {
  return guarded([&] {
    int err = raw->lib.copy_mem_image(dst, static_cast<int>(row_bytes), 0);
    raw->lib.free_image();
    return err;
  });
}

const char *shim_error_text(int code) {
  const char *text = nullptr;
  guarded([&] {
    text = LibRaw::strerror(code);
    return 0;
  });
  return text ? text : "unknown LibRaw error";
}

size_t shim_layout(size_t *out) {
  const size_t values[] = {
      sizeof(shim_thumb),
      offsetof(shim_thumb, height),
      offsetof(shim_thumb, is_jpeg),
      sizeof(shim_info),
      offsetof(shim_info, height),
      offsetof(shim_info, flip),
      offsetof(shim_info, thumb_count),
      offsetof(shim_info, thumbs),
      offsetof(shim_info, make),
      offsetof(shim_info, model),
      offsetof(shim_info, lens),
      offsetof(shim_info, iso),
      offsetof(shim_info, shutter),
      offsetof(shim_info, aperture),
      offsetof(shim_info, focal),
      offsetof(shim_info, captured_unix),
      offsetof(shim_info, as_shot_mul),
  };
  memcpy(out, values, sizeof(values));
  return sizeof(values) / sizeof(values[0]);
}
