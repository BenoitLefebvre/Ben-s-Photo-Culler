#include "libraw_shim.h"

#include <libraw.h>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <ctime>
#include <memory>
#include <new>

static_assert(SHIM_MAX_THUMBS == LIBRAW_THUMBNAIL_MAXCOUNT, "thumbnail list size changed");

namespace {

struct Reader : LibRaw {
  // The photo's frame as the file gives it. LibRaw later moves an edge that
  // does not fall on a whole color pattern, making the frame smaller.
  libraw_raw_inset_crop_t stored_frame{};

  // Without the flag, LibRaw prints the path of every damaged file.
  Reader() : LibRaw(LIBRAW_OPTIONS_NO_DATAERR_CALLBACK) {
    callbacks.post_identify_cb = [](void *self) {
      auto *reader = static_cast<Reader *>(static_cast<LibRaw *>(self));
      reader->stored_frame = reader->imgdata.sizes.raw_inset_crops[0];
    };
  }

  int diagonal_width() const { return libraw_internal_data.internal_output_params.fuji_width; }
  bool reshapes() const { return diagonal_width() || imgdata.sizes.pixel_aspect != 1; }

  // The size of the developed image. Sensors with diagonal rows are turned
  // upright and pixels that are not square are made so, with the same
  // rounding as LibRaw's fuji_rotate() and stretch().
  void developed_size(uint32_t &width, uint32_t &height) const {
    const auto &sizes = imgdata.sizes;
    width = sizes.width;
    height = sizes.height;
    if (const int diagonal = diagonal_width()) {
      width = static_cast<uint32_t>(diagonal / sqrt(0.5));
      height = static_cast<uint32_t>((sizes.height - diagonal) / sqrt(0.5));
    } else if (sizes.pixel_aspect < 1) {
      height = static_cast<uint32_t>(sizes.height / sizes.pixel_aspect + 0.5);
    } else if (sizes.pixel_aspect > 1) {
      width = static_cast<uint32_t>(sizes.width * sizes.pixel_aspect + 0.5);
    }
  }
};

} // namespace

struct shim_raw {
  Reader lib;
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

// LibRaw read the camera's clock in this computer's time zone; undo that.
int64_t camera_clock(time_t timestamp) {
  tm local;
  if (timestamp <= 0 || !localtime_r(&timestamp, &local))
    return 0;
  return timegm(&local);
}

void fill_frame(const Reader &lib, shim_info &info) {
  const auto &sizes = lib.imgdata.sizes;
  auto frame = sizes.raw_inset_crops[0];
  const auto &stored = lib.stored_frame;
  if (stored.cwidth && stored.cheight && stored.cleft <= frame.cleft &&
      stored.ctop <= frame.ctop &&
      stored.cleft + stored.cwidth == frame.cleft + frame.cwidth &&
      stored.ctop + stored.cheight == frame.ctop + frame.cheight)
    frame = stored; // only rounded, see Reader

  info.frame_width = info.width;
  info.frame_height = info.height;
  if (lib.reshapes())
    return; // the frame is measured before that
  // The frame is measured on the whole sensor, the image starts at the margins.
  const int left = std::max(frame.cleft - sizes.left_margin, 0);
  const int top = std::max(frame.ctop - sizes.top_margin, 0);
  const int right = std::min<int>(frame.cleft + frame.cwidth - sizes.left_margin, info.width);
  const int bottom = std::min<int>(frame.ctop + frame.cheight - sizes.top_margin, info.height);
  if (!frame.cwidth || !frame.cheight || right <= left || bottom <= top)
    return;
  info.frame_left = left;
  info.frame_top = top;
  info.frame_width = right - left;
  info.frame_height = bottom - top;
}

void fill_info(const Reader &lib, shim_info &info) {
  const libraw_data_t &data = lib.imgdata;
  info = {};
  lib.developed_size(info.width, info.height);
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
  info.captured_unix = camera_clock(data.other.timestamp);
  for (int i = 0; i < 4; i++)
    info.as_shot_mul[i] = data.color.cam_mul[i];
  if (data.idata.colors == 3)
    for (int i = 0; i < 3; i++)
      for (int j = 0; j < 3; j++)
        info.cam_xyz[i][j] = data.color.cam_xyz[i][j];
  info.adobe_rgb = data.makernotes.common.ColorSpace == LIBRAW_COLORSPACE_AdobeRGB;
  info.monochrome = data.idata.colors == 1;
  fill_frame(lib, info);
}

} // namespace

int shim_open(const char *path, shim_raw **out, shim_info *info) {
  return guarded([&] {
    auto raw = std::make_unique<shim_raw>();
    if (int err = raw->lib.open_file(path))
      return err;
    fill_info(raw->lib, *info);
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

int shim_xmp(shim_raw *raw, const uint8_t **data, size_t *len) {
  return guarded([&] {
    const auto &idata = raw->lib.imgdata.idata;
    *data = reinterpret_cast<const uint8_t *>(idata.xmpdata);
    *len = idata.xmpdata ? idata.xmplen : 0;
    return 0;
  });
}

int shim_thumb_jpeg(shim_raw *raw, int index, const uint8_t **data, size_t *len) {
  return guarded([&] {
    // Far more than any camera's preview.
    const auto &list = raw->lib.imgdata.thumbs_list;
    if (index >= 0 && index < list.thumbcount && list.thumblist[index].tlength > (100u << 20))
      return static_cast<int>(LIBRAW_UNSUPPORTED_THUMBNAIL);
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
      offsetof(shim_info, cam_xyz),
      offsetof(shim_info, adobe_rgb),
      offsetof(shim_info, frame_left),
      offsetof(shim_info, frame_top),
      offsetof(shim_info, frame_width),
      offsetof(shim_info, frame_height),
      offsetof(shim_info, monochrome),
  };
  memcpy(out, values, sizeof(values));
  return sizeof(values) / sizeof(values[0]);
}
