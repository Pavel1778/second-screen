//! Colour conversion for the client shader.
//!
//! The host signals BT.709 with **limited** range (verified: x264enc writes
//! `color_range=tv`), so the shader must expand 16..235 / 16..240 to 0..1 before
//! applying the BT.709 matrix. Per the project spec no ICC profile is sent and
//! no "extra saturation" is applied: the conversion is neutral and exact.
//!
//! The matrices here are passed to the shader as a constant buffer, so they are
//! computed and unit tested on the CPU.

/// Range of the incoming YUV samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Range {
    /// 16..235 luma, 16..240 chroma (what our encoder produces).
    Limited,
    /// 0..255, used only for foreign test material.
    Full,
}

impl Range {
    pub fn from_label(label: &str) -> Option<Self> {
        match label.to_ascii_lowercase().as_str() {
            "limited" | "tv" => Some(Self::Limited),
            "full" | "pc" => Some(Self::Full),
            _ => None,
        }
    }
}

/// Rows of the RGB matrix applied to normalised (Y, Cb, Cr).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorMatrix {
    pub rows: [[f32; 3]; 3],
}

impl ColorMatrix {
    /// BT.709 non-constant-luminance matrix, neutral, no gamut tweak.
    pub fn bt709(range: Range) -> Self {
        // Normalisation of the sample values happens in the shader; the matrix
        // itself is the standard BT.709 one.
        let rows = [
            [1.0, 0.0, 1.574_8],
            [1.0, -0.187_324, -0.468_124],
            [1.0, 1.855_6, 0.0],
        ];
        let _ = range; // both ranges share the matrix; only scaling differs
        Self { rows }
    }

    /// Applies the matrix to one sample. Same maths as the shader, so tests can
    /// pin the numbers the GPU will produce.
    pub fn apply(&self, yuv: [f32; 3]) -> [f32; 3] {
        let mut rgb = [0.0f32; 3];
        for (row, out) in self.rows.iter().zip(rgb.iter_mut()) {
            *out = row[0] * yuv[0] + row[1] * yuv[1] + row[2] * yuv[2];
            *out = out.clamp(0.0, 1.0);
        }
        rgb
    }
}

impl Default for ColorMatrix {
    fn default() -> Self {
        Self::bt709(Range::Limited)
    }
}

/// Turns 8-bit samples into normalised Y, Cb, Cr for the shader.
pub fn normalize(y: u8, cb: u8, cr: u8, range: Range) -> [f32; 3] {
    let (y, cb, cr) = (f32::from(y), f32::from(cb), f32::from(cr));
    match range {
        Range::Limited => [
            (y - 16.0) / 219.0,
            (cb - 128.0) / 224.0,
            (cr - 128.0) / 224.0,
        ],
        Range::Full => [y / 255.0, (cb - 128.0) / 255.0, (cr - 128.0) / 255.0],
    }
}

/// HLSL source of the full-screen blit. Two planes are sampled separately
/// (R8 luma, R8G8 chroma) because that avoids relying on driver support for
/// shader-resource views of NV12 textures.
pub const SHADER_SOURCE: &str = r#"
struct VsOut {
    float4 position : SV_Position;
    float2 texcoord : TEXCOORD0;
};

VsOut vs_main(uint vertex_id : SV_VertexID) {
    // One oversized triangle covers the viewport; no vertex buffer needed.
    float2 corner = float2(
        (vertex_id == 2) ? 3.0 : -1.0,
        (vertex_id == 1) ? 3.0 : -1.0);
    VsOut output;
    output.position = float4(corner, 0.0, 1.0);
    output.texcoord = float2((corner.x + 1.0) * 0.5, 1.0 - (corner.y + 1.0) * 0.5);
    return output;
}

Texture2D<float> luma_texture : register(t0);
Texture2D<float2> chroma_texture : register(t1);
SamplerState linear_sampler : register(s0);

cbuffer ColorParams : register(b0) {
    float4 matrix_row0;
    float4 matrix_row1;
    float4 matrix_row2;
    float4 range_params; // x = luma offset, y = luma scale, z = chroma offset, w = chroma scale
};

float4 ps_main(VsOut input) : SV_Target {
    float y = luma_texture.Sample(linear_sampler, input.texcoord).r * 255.0;
    float2 chroma = chroma_texture.Sample(linear_sampler, input.texcoord).rg * 255.0;

    float3 yuv = float3(
        (y - range_params.x) * range_params.y,
        (chroma.x - range_params.z) * range_params.w,
        (chroma.y - range_params.z) * range_params.w);

    float3 rgb = float3(
        dot(matrix_row0.xyz, yuv),
        dot(matrix_row1.xyz, yuv),
        dot(matrix_row2.xyz, yuv));

    return float4(saturate(rgb), 1.0);
}
"#;

/// Constants that match [`SHADER_SOURCE`] and are uploaded once.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorParams {
    pub rows: [[f32; 4]; 4],
}

impl ColorParams {
    pub fn new(matrix: ColorMatrix, range: Range) -> Self {
        let mut rows = [[0.0f32; 4]; 4];
        rows[0][0] = matrix.rows[0][0];
        rows[0][1] = matrix.rows[0][1];
        rows[0][2] = matrix.rows[0][2];
        rows[1][0] = matrix.rows[1][0];
        rows[1][1] = matrix.rows[1][1];
        rows[1][2] = matrix.rows[1][2];
        rows[2][0] = matrix.rows[2][0];
        rows[2][1] = matrix.rows[2][1];
        rows[2][2] = matrix.rows[2][2];
        rows[3] = match range {
            Range::Limited => [16.0, 1.0 / 219.0, 128.0, 1.0 / 224.0],
            Range::Full => [0.0, 1.0 / 255.0, 128.0, 1.0 / 255.0],
        };
        Self { rows }
    }
}

/// Converts planar I420 to NV12 (two planes) when the decoder offers only I420.
/// Both inputs use tightly packed rows; `width` and `height` must be even.
pub fn i420_to_nv12(
    width: usize,
    height: usize,
    y: &[u8],
    u: &[u8],
    v: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), ColorError> {
    if width % 2 != 0 || height % 2 != 0 {
        return Err(ColorError::OddDimensions { width, height });
    }
    let chroma_len = (width / 2) * (height / 2);
    if y.len() != width * height || u.len() != chroma_len || v.len() != chroma_len {
        return Err(ColorError::PlaneSize {
            expected_y: width * height,
            got_y: y.len(),
            expected_chroma: chroma_len,
            got_u: u.len(),
            got_v: v.len(),
        });
    }
    let mut uv = Vec::with_capacity(chroma_len * 2);
    for index in 0..chroma_len {
        uv.push(u[index]);
        uv.push(v[index]);
    }
    Ok((y.to_vec(), uv))
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ColorError {
    #[error("I420 requires even dimensions, got {width}x{height}")]
    OddDimensions { width: usize, height: usize },
    #[error(
        "plane sizes do not match: Y {got_y} (expected {expected_y}), U {got_u}, V {got_v} (expected {expected_chroma} each)"
    )]
    PlaneSize {
        expected_y: usize,
        got_y: usize,
        expected_chroma: usize,
        got_u: usize,
        got_v: usize,
    },
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn close(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 0.01
    }

    #[test]
    fn limited_range_black_and_white_are_exact() {
        let matrix = ColorMatrix::bt709(Range::Limited);
        let black = matrix.apply(normalize(16, 128, 128, Range::Limited));
        let white = matrix.apply(normalize(235, 128, 128, Range::Limited));
        assert_eq!(black, [0.0, 0.0, 0.0]);
        assert_eq!(white, [1.0, 1.0, 1.0]);
    }

    #[test]
    fn limited_range_primary_colours_match_bt709() {
        let matrix = ColorMatrix::bt709(Range::Limited);
        // BT.709 limited range primaries.
        let red = matrix.apply(normalize(63, 102, 240, Range::Limited));
        assert!(
            close(red[0], 1.0) && close(red[1], 0.0) && close(red[2], 0.0),
            "{red:?}"
        );
        let green = matrix.apply(normalize(173, 42, 26, Range::Limited));
        assert!(
            close(green[0], 0.0) && close(green[1], 1.0) && close(green[2], 0.0),
            "{green:?}"
        );
        let blue = matrix.apply(normalize(32, 240, 118, Range::Limited));
        assert!(
            close(blue[0], 0.0) && close(blue[1], 0.0) && close(blue[2], 1.0),
            "{blue:?}"
        );
    }

    #[test]
    fn full_range_uses_a_different_scale() {
        let limited = ColorParams::new(ColorMatrix::bt709(Range::Limited), Range::Limited);
        let full = ColorParams::new(ColorMatrix::bt709(Range::Full), Range::Full);
        assert_eq!(limited.rows[3], [16.0, 1.0 / 219.0, 128.0, 1.0 / 224.0]);
        assert_eq!(full.rows[3], [0.0, 1.0 / 255.0, 128.0, 1.0 / 255.0]);
    }

    #[test]
    fn mid_grey_is_neutral() {
        let matrix = ColorMatrix::bt709(Range::Limited);
        let grey = matrix.apply(normalize(126, 128, 128, Range::Limited));
        assert!(
            close(grey[0], 0.502) && grey[0] == grey[1] && grey[1] == grey[2],
            "{grey:?}"
        );
    }

    #[test]
    fn i420_to_nv12_interleaves_chroma() {
        let (y, uv) = i420_to_nv12(4, 2, &[1, 2, 3, 4, 5, 6, 7, 8], &[10, 11], &[20, 21]).unwrap();
        assert_eq!(y, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(uv, vec![10, 20, 11, 21]);
    }

    #[test]
    fn i420_rejects_odd_sizes_and_short_planes() {
        assert_eq!(
            i420_to_nv12(3, 2, &[0; 6], &[0; 1], &[0; 1]),
            Err(ColorError::OddDimensions {
                width: 3,
                height: 2
            })
        );
        assert!(matches!(
            i420_to_nv12(2, 2, &[0; 2], &[0; 1], &[0; 1]),
            Err(ColorError::PlaneSize { .. })
        ));
    }

    #[test]
    fn range_labels_are_parsed() {
        assert_eq!(Range::from_label("limited"), Some(Range::Limited));
        assert_eq!(Range::from_label("TV"), Some(Range::Limited));
        assert_eq!(Range::from_label("full"), Some(Range::Full));
        assert_eq!(Range::from_label("weird"), None);
    }
}
