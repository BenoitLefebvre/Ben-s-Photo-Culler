#include "libraw_shim.h"

#include <libraw.h>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <ctime>
#include <memory>
#include <new>
#include <vector>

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
  shim_info info{}; // as the file was opened
  bool unpacked = false;
  // Set once shim_sensor has checked everything.
  int sensor_by = 0;
  uint32_t sensor_left = 0, sensor_top = 0, sensor_width = 0, sensor_height = 0;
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
  info.raw_width = data.sizes.raw_width;
  info.raw_height = data.sizes.raw_height;
  fill_frame(lib, info);
}

int unpack(shim_raw *raw) {
  if (raw->unpacked)
    return 0;
  // LibRaw fills damaged or missing sensor data with garbage and still
  // reports success; its error count is the only sign.
  const int errors_before = raw->lib.error_count();
  if (int err = raw->lib.unpack())
    return err;
  if (raw->lib.error_count() != errors_before)
    return LIBRAW_DATA_ERROR;
  raw->unpacked = true;
  return 0;
}

// Whether the color filters repeat every 2 x 2 pixels and are one red, one blue
// and two green ones. LibRaw calls the second green 3.
bool has_plain_mosaic(const libraw_iparams_t &idata) {
  const unsigned filters = idata.filters;
  if (idata.colors != 3 || filters < 1000 || filters != (filters & 0xff) * 0x01010101u)
    return false;
  int count[4] = {};
  for (int i = 0; i < 4; i++)
    count[filters >> (2 * i) & 3]++;
  return count[0] == 1 && count[2] == 1;
}

// The levels of the mosaic. Everything is taken from the copies that LibRaw
// makes of its values right after unpacking: developing subtracts black from
// its own data and changes `color` to match.
struct Mosaic {
  const libraw_rawdata_t &data;
  // The photo's frame, from the corner of the visible image and of the data.
  uint32_t left, top, raw_left, raw_top;

  explicit Mosaic(const shim_raw &raw)
      : data(raw.lib.imgdata.rawdata), left(raw.info.frame_left), top(raw.info.frame_top),
        raw_left(left + data.sizes.left_margin), raw_top(top + data.sizes.top_margin) {}

  // Whether the frame is inside the data and the pattern of black inside its
  // table.
  bool is_sound(const shim_info &info) const {
    const auto &sizes = data.sizes;
    const uint64_t rows = data.color.cblack[4], columns = data.color.cblack[5];
    const bool pattern_fits =
        rows <= LIBRAW_CBLACK_SIZE && columns <= LIBRAW_CBLACK_SIZE &&
        rows * columns <= LIBRAW_CBLACK_SIZE - 6;
    return pattern_fits && sizes.raw_pitch / 2 >= sizes.raw_width &&
           uint64_t(raw_left) + info.frame_width <= sizes.raw_width &&
           uint64_t(raw_top) + info.frame_height <= sizes.raw_height;
  }

  // The place is counted from the corner of the frame.
  int color(uint32_t row, uint32_t column) const {
    row += top;
    column += left;
    return data.iparams.filters >> (((row << 1 & 14) | (column & 1)) << 1) & 3;
  }

  const uint16_t *row(uint32_t row) const {
    return data.raw_image + size_t(raw_top + row) * (data.sizes.raw_pitch / 2) + raw_left;
  }

  bool has_black_pattern() const { return data.color.cblack[4] && data.color.cblack[5]; }

  // The same for one pixel.
  uint32_t black_pattern(uint32_t row, uint32_t column) const {
    const unsigned *cblack = data.color.cblack;
    return cblack[6 + size_t((top + row) % cblack[4]) * cblack[5] + (left + column) % cblack[5]];
  }

  // The part of black that a pattern adds, for the pixels of one row from an even
  // column on.
  void add_black_pattern(uint32_t row, uint32_t column, uint32_t by,
                         std::vector<uint64_t> &sums) const {
    const unsigned *cblack = data.color.cblack;
    const unsigned columns = cblack[5];
    const unsigned *line = cblack + 6 + size_t((top + row) % cblack[4]) * columns;
    uint64_t *sum = sums.data() + (row & 1) * 2;
    uint32_t at = (left + column) % columns;
    for (size_t x = 0; x < sums.size() / 4; x++, sum += 4)
      for (uint32_t i = 0; i < by; i++) {
        sum[i & 1] += line[at];
        if (++at == columns)
          at = 0;
      }
  }
};

// Unpacks the sensor data. Fails if it is not a mosaic whose levels are known.
int open_mosaic(shim_raw *raw) {
  // Known before the slow part, unless something was developed already.
  if (!raw->unpacked && (!has_plain_mosaic(raw->lib.imgdata.idata) || raw->lib.reshapes()))
    return LIBRAW_NOT_IMPLEMENTED;
  if (int err = unpack(raw))
    return err;

  const auto &data = raw->lib.imgdata.rawdata;
  // Phase One's compressed data needs corrections that LibRaw makes only when
  // it develops. Some data has the white balance in it already.
  if (!data.raw_image || !has_plain_mosaic(data.iparams) || data.ioparams.fuji_width ||
      data.sizes.pixel_aspect != 1 || data.ph1_cblack || data.ph1_rblack ||
      data.color.as_shot_wb_applied & LIBRAW_ASWB_APPLIED)
    return LIBRAW_NOT_IMPLEMENTED;
  if (!Mosaic(*raw).is_sound(raw->info))
    return LIBRAW_DATA_ERROR;
  return 0;
}

// A pixel past an edge is taken from as far inside, where the color is the same.
uint32_t mirrored(int64_t at, uint32_t size) {
  const int64_t last = int64_t(size) - 1;
  while (at < 0 || at > last)
    at = at < 0 ? -at : 2 * last - at;
  return static_cast<uint32_t>(at);
}

// Reads a row as shim_levels does. False if the levels make no sense.
bool read_row(const shim_raw &raw, const Mosaic &mosaic, const float *multipliers, int64_t left,
              int64_t top, size_t width, float *to) {
  const auto &levels = mosaic.data.color;
  const float white = levels.maximum;
  const bool has_pattern = mosaic.has_black_pattern();
  const uint32_t row = mirrored(top, raw.info.frame_height);
  const uint16_t *from = mosaic.row(row);
  float black[2], multiplier[2];
  for (int i = 0; i < 2; i++) {
    const int filter = mosaic.color(row, i);
    black[i] = float(levels.black) + levels.cblack[filter];
    multiplier[i] = multipliers[filter == 3 ? 1 : filter];
  }
  for (size_t x = 0; x < width; x++) {
    const uint32_t column = mirrored(left + int64_t(x), raw.info.frame_width);
    float dark = black[column & 1];
    if (has_pattern)
      dark += mosaic.black_pattern(row, column);
    if (!(white > dark))
      return false;
    to[x] = (from[column] - dark) / (white - dark) * multiplier[column & 1];
  }
  return true;
}

} // namespace

int shim_open(const char *path, shim_raw **out, shim_info *info) {
  return guarded([&] {
    auto raw = std::make_unique<shim_raw>();
    if (int err = raw->lib.open_file(path))
      return err;
    fill_info(raw->lib, *info);
    raw->info = *info;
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

    if (int err = unpack(raw))
      return err;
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

// What copy_mem_image does with the settings of shim_decode: nothing is turned,
// and the curve is a straight line.
int shim_decode_rows(shim_raw *raw, uint32_t top, uint32_t rows, uint16_t *dst) {
  return guarded([&]() -> int {
    const auto &data = raw->lib.imgdata;
    const uint32_t width = data.sizes.width;
    if (!data.image || data.sizes.flip)
      return LIBRAW_OUT_OF_ORDER_CALL;
    if (top > data.sizes.height || rows > data.sizes.height - top)
      return LIBRAW_BAD_CROP;
    const bool is_gray = data.idata.colors == 1;
    const ushort(*from)[4] = data.image + size_t(top) * width;
    for (size_t left = size_t(rows) * width; left; left--, from++, dst += 3) {
      for (int c = 0; c < 3; c++)
        dst[c] = (*from)[is_gray ? 0 : c];
    }
    return 0;
  });
}

void shim_decode_free(shim_raw *raw) { raw->lib.free_image(); }

int shim_keep(shim_raw *raw) {
  return guarded([&]() -> int {
    if (int err = open_mosaic(raw))
      return err;
    raw->lib.recycle_datastream();
    return 0;
  });
}

int shim_sensor(shim_raw *raw, int by, uint32_t left, uint32_t top, uint32_t *width,
                uint32_t *height) {
  return guarded([&]() -> int {
    raw->sensor_by = 0;
    const shim_info &info = raw->info;
    if (by < 2 || by % 2 || left % 2 || top % 2 || left >= info.frame_width ||
        top >= info.frame_height)
      return LIBRAW_NOT_IMPLEMENTED;
    if (int err = open_mosaic(raw))
      return err;
    *width = std::min(*width, (info.frame_width - left) / by);
    *height = std::min(*height, (info.frame_height - top) / by);
    if (!*width || !*height)
      return LIBRAW_NOT_IMPLEMENTED;
    raw->sensor_by = by;
    raw->sensor_left = left;
    raw->sensor_top = top;
    raw->sensor_width = *width;
    raw->sensor_height = *height;
    return 0;
  });
}

int shim_sensor_copy(shim_raw *raw, const float *multipliers, float limit, float nearly_full,
                     uint16_t *dst) {
  return guarded([&]() -> int {
    if (!raw->sensor_by)
      return LIBRAW_OUT_OF_ORDER_CALL;
    const Mosaic mosaic(*raw);
    const auto &levels = mosaic.data.color;
    const uint32_t by = raw->sensor_by;
    const uint32_t left = raw->sensor_left, top = raw->sensor_top;
    const uint32_t width = raw->sensor_width, height = raw->sensor_height;
    const double count = double(by / 2) * (by / 2);
    const double white = levels.maximum;

    // One sum for each place of the 2 x 2 pattern.
    int color[4];
    double black[4];
    for (int place = 0; place < 4; place++) {
      const int filter = mosaic.color(place >> 1, place & 1);
      color[place] = filter == 3 ? 1 : filter;
      black[place] = double(levels.black) + levels.cblack[filter];
    }
    std::vector<uint64_t> sums(size_t(width) * 4);
    std::vector<uint64_t> pattern(mosaic.has_black_pattern() ? sums.size() : 0);

    // What making full squares of 2 x 2 neutral adds to each color.
    std::vector<double> neutral(multipliers ? size_t(width) * 3 : 0);
    const auto make_neutral = [&](uint32_t row, uint32_t column, double *sum) {
      double level[3] = {};
      for (int place = 0; place < 4; place++) {
        const uint32_t y = row + (place >> 1), x = column + (place & 1);
        const double dark = black[place] + (pattern.empty() ? 0 : mosaic.black_pattern(y, left + x));
        if (!(white > dark))
          return; // found again below
        level[color[place]] += (mosaic.row(y)[left + x] - dark) / (white - dark);
      }
      level[1] /= 2;
      const double most = std::max({level[0], level[1], level[2]});
      const double full = std::clamp((most - nearly_full) / (1.0 - nearly_full), 0.0, 1.0);
      for (int c = 0; c < 3; c++) {
        const double balanced = level[c] * multipliers[c];
        sum[c] += (std::min<double>(balanced, limit) - balanced) * full / multipliers[c];
      }
    };
    // No square is nearly full unless one of its pixels reads this much.
    const double darkest = *std::min_element(black, black + 4);
    const double bright = darkest + nearly_full * (white - darkest);
    for (uint32_t y = 0; y < height; y++) {
      std::fill(sums.begin(), sums.end(), 0);
      std::fill(pattern.begin(), pattern.end(), 0);
      const uint32_t first = top + y * by;
      for (uint32_t row = first; row < first + by; row++) {
        const uint16_t *from = mosaic.row(row) + left;
        uint64_t *sum = sums.data() + (row & 1) * 2;
        for (uint32_t x = 0; x < width; x++, sum += 4) {
          uint64_t even = 0, odd = 0;
          for (uint32_t i = 0; i < by; i += 2, from += 2) {
            even += from[0];
            odd += from[1];
          }
          sum[0] += even;
          sum[1] += odd;
        }
        if (!pattern.empty())
          mosaic.add_black_pattern(row, left, by, pattern);
      }
      if (multipliers) {
        std::fill(neutral.begin(), neutral.end(), 0);
        const uint32_t columns = width * by;
        for (uint32_t row = first; row < first + by; row += 2) {
          const uint16_t *upper = mosaic.row(row) + left, *lower = mosaic.row(row + 1) + left;
          // Quick to find out, and true for few rows.
          uint16_t most = 0;
          for (uint32_t x = 0; x < columns; x++)
            most = std::max({most, upper[x], lower[x]});
          if (most < bright)
            continue;
          for (uint32_t x = 0; x < columns; x += 2)
            if (std::max({upper[x], upper[x + 1], lower[x], lower[x + 1]}) >= bright)
              make_neutral(row, x, &neutral[size_t(x / by) * 3]);
        }
      }
      for (size_t x = 0; x < width; x++, dst += 3) {
        double value[3] = {};
        for (int place = 0; place < 4; place++) {
          const size_t at = x * 4 + place;
          const double dark = black[place] + (pattern.empty() ? 0 : pattern[at] / count);
          if (!(white > dark))
            return LIBRAW_DATA_ERROR;
          value[color[place]] += (sums[at] / count - dark) / (white - dark);
        }
        value[1] /= 2;
        for (int c = 0; c < 3; c++) {
          if (multipliers)
            value[c] += neutral[x * 3 + c] / count;
          dst[c] = static_cast<uint16_t>(std::clamp(value[c] * 60000 + 2000.5, 0.0, 65535.0));
        }
      }
    }
    return 0;
  });
}

// The filters are those of Malvar, He and Cutler, "High-quality linear
// interpolation for demosaicing of Bayer-patterned color images" (2004): the
// mean of the nearest pixels with the wanted color, corrected by how much the
// pixel's own color bends there. That needs colors that change alike, so they
// are balanced first.
int shim_sensor_part(shim_raw *raw, const float *multipliers, uint32_t left, uint32_t top,
                     uint32_t width, uint32_t height, uint16_t *dst) {
  return guarded([&]() -> int {
    const shim_info &info = raw->info;
    if (!width || !height || uint64_t(left) + width > info.frame_width ||
        uint64_t(top) + height > info.frame_height || info.frame_width < 4 ||
        info.frame_height < 4)
      return LIBRAW_NOT_IMPLEMENTED;
    if (int err = open_mosaic(raw))
      return err;
    const Mosaic mosaic(*raw);
    // Five rows with two more pixels on each side, balanced.
    constexpr int64_t reach = 2;
    const size_t stride = size_t(width) + 2 * reach;
    std::vector<float> lines(5 * stride);
    const auto line = [&](int64_t y) { return lines.data() + size_t((y + 5) % 5) * stride + reach; };
    const auto read = [&](int64_t y) {
      return read_row(*raw, mosaic, multipliers, left - reach, top + y, stride, line(y) - reach);
    };
    for (int64_t y = -reach; y < reach; y++)
      if (!read(y))
        return LIBRAW_DATA_ERROR;

    const float scale[3] = {60000 / multipliers[0], 60000 / multipliers[1],
                            60000 / multipliers[2]};
    for (int64_t y = 0; y < height; y++) {
      if (!read(y + reach))
        return LIBRAW_DATA_ERROR;
      const float *up2 = line(y - 2), *up = line(y - 1), *row = line(y), *down = line(y + 1),
                  *down2 = line(y + 2);
      // Red and green share a row, or blue and green.
      const int filters[2] = {mosaic.color(top + y, left), mosaic.color(top + y, left + 1)};
      const int here = filters[0] == 0 || filters[1] == 0 ? 0 : 2;
      for (int64_t x = 0; x < width; x++, dst += 3) {
        const int filter = filters[x & 1];
        const float own = row[x];
        const float across = row[x - 1] + row[x + 1], along = up[x] + down[x];
        const float across2 = row[x - 2] + row[x + 2], along2 = up2[x] + down2[x];
        const float diagonal = up[x - 1] + up[x + 1] + down[x - 1] + down[x + 1];
        float value[3];
        if (filter == here) {
          value[here] = own;
          value[1] = (4 * own + 2 * (across + along) - across2 - along2) / 8;
          value[2 - here] = (6 * own + 2 * diagonal - 1.5f * (across2 + along2)) / 8;
        } else {
          value[1] = own;
          value[here] = (5 * own + 4 * across - diagonal - across2 + 0.5f * along2) / 8;
          value[2 - here] = (5 * own + 4 * along - diagonal - along2 + 0.5f * across2) / 8;
        }
        for (int c = 0; c < 3; c++)
          dst[c] = static_cast<uint16_t>(std::clamp(value[c] * scale[c] + 2000.5f, 0.0f, 65535.0f));
      }
    }
    return 0;
  });
}

int shim_levels(shim_raw *raw, const float *multipliers, int32_t left, int32_t top, uint32_t width,
                uint32_t height, float *dst, uint8_t *colors) {
  return guarded([&]() -> int {
    const uint32_t across = raw->info.frame_width, down = raw->info.frame_height;
    if (!width || !height || across < 4 || down < 4)
      return LIBRAW_NOT_IMPLEMENTED;
    if (int err = open_mosaic(raw))
      return err;
    const Mosaic mosaic(*raw);
    for (int i = 0; i < 4; i++) {
      const int filter = mosaic.color(mirrored(int64_t(top) + i / 2, down),
                                      mirrored(int64_t(left) + i % 2, across));
      colors[i] = static_cast<uint8_t>(filter == 3 ? 1 : filter);
    }
    for (uint32_t y = 0; y < height; y++, dst += width)
      if (!read_row(*raw, mosaic, multipliers, left, int64_t(top) + y, width, dst))
        return LIBRAW_DATA_ERROR;
    return 0;
  });
}

int shim_every_pixel(shim_raw *raw, int quality, const float *multipliers, uint32_t *width,
                     uint32_t *height) {
  return guarded([&]() -> int {
    if (int err = open_mosaic(raw))
      return err;
    auto &params = raw->lib.imgdata.params;
    const auto before = params;
    params.output_color = 0;
    params.output_bps = 16;
    params.use_camera_wb = params.use_auto_wb = 0;
    for (int c = 0; c < 4; c++)
      params.user_mul[c] = multipliers[c == 3 ? 1 : c];
    params.no_auto_bright = 1;
    // Else the level at which the sensor is full would follow the photo.
    params.adjust_maximum_thr = 0;
    params.highlight = 1;
    params.user_flip = 0;
    params.half_size = 0;
    params.user_qual = quality;
    params.cropbox[0] = raw->info.frame_left;
    params.cropbox[1] = raw->info.frame_top;
    params.cropbox[2] = raw->info.frame_width;
    params.cropbox[3] = raw->info.frame_height;
    const int err = raw->lib.dcraw_process();
    params = before;
    if (err)
      return err;
    *width = raw->lib.imgdata.sizes.width;
    *height = raw->lib.imgdata.sizes.height;
    return 0;
  });
}

int shim_every_pixel_copy(shim_raw *raw, const float *multipliers, uint16_t *dst) {
  return guarded([&]() -> int {
    const auto &data = raw->lib.imgdata;
    if (!data.image)
      return LIBRAW_OUT_OF_ORDER_CALL;
    // The color with the largest multiplier fills all 16 bits.
    const float most = std::max({multipliers[0], multipliers[1], multipliers[2]});
    float scale[3];
    for (int c = 0; c < 3; c++)
      scale[c] = most / multipliers[c] / 65535 * 60000;
    const ushort(*from)[4] = data.image;
    for (size_t left = size_t(data.sizes.width) * data.sizes.height; left; left--, from++, dst += 3)
      for (int c = 0; c < 3; c++)
        dst[c] = static_cast<uint16_t>(
            std::min((*from)[c] * scale[c] + 2000.5f, 65535.0f));
    raw->lib.free_image();
    return 0;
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
      offsetof(shim_info, raw_width),
      offsetof(shim_info, raw_height),
  };
  memcpy(out, values, sizeof(values));
  return sizeof(values) / sizeof(values[0]);
}
