use anyhow::{Context, Result};
use fast_image_resize as fr;

/// JPEGをデコードし、アスペクト比維持で(dst_w, dst_h)にレターボックス収納した
/// BGRAバッファ(黒余白)を返す。Shortsは9:16なので左右が黒になる。
pub fn letterbox_bgra(jpeg: &[u8], dst_w: u32, dst_h: u32) -> Result<Vec<u8>> {
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg)
        .context("JPEGデコード失敗")?
        .into_rgb8();
    let (sw, sh) = img.dimensions();
    let scale = f64::min(dst_w as f64 / sw as f64, dst_h as f64 / sh as f64);
    let fw = ((sw as f64 * scale) as u32).clamp(1, dst_w);
    let fh = ((sh as f64 * scale) as u32).clamp(1, dst_h);

    let src = fr::images::Image::from_vec_u8(sw, sh, img.into_raw(), fr::PixelType::U8x3)?;
    let mut dst = fr::images::Image::new(fw, fh, fr::PixelType::U8x3);
    let mut resizer = fr::Resizer::new();
    resizer.resize(
        &src,
        &mut dst,
        &fr::ResizeOptions::new()
            .resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear)),
    )?;

    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];
    let ox = (dst_w - fw) / 2;
    let oy = (dst_h - fh) / 2;
    let rgb = dst.buffer();
    for y in 0..fh {
        for x in 0..fw {
            let s = ((y * fw + x) * 3) as usize;
            let d = (((oy + y) * dst_w + (ox + x)) * 4) as usize;
            out[d] = rgb[s + 2];
            out[d + 1] = rgb[s + 1];
            out[d + 2] = rgb[s];
        }
    }
    Ok(out)
}
