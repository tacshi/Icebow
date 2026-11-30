use anyhow::{Result, anyhow};
use jpeg_encoder::{ColorType, Encoder};

const QUALITY: u8 = 70;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rgb {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Rgb {
    pub(super) fn scaled(&self, most: u32) -> Rgb {
        if most == 0 || most >= self.width {
            return self.clone();
        }
        let width = most;
        let height = ((u64::from(self.height) * u64::from(width)) / u64::from(self.width)).max(1) as u32;
        let mut data = Vec::with_capacity(width as usize * height as usize * 3);
        let span = |at: u32, of: u32, whole: u32| {
            let from = (u64::from(at) * u64::from(whole) / u64::from(of)) as usize;
            let to = (u64::from(at + 1) * u64::from(whole) / u64::from(of)) as usize;
            from..to.max(from + 1)
        };
        for y in 0..height {
            let rows = span(y, height, self.height);
            for x in 0..width {
                let columns = span(x, width, self.width);
                let mut sum = [0_u32; 3];
                let mut count = 0_u32;
                for row in rows.clone() {
                    let line = row * self.width as usize;
                    for column in columns.clone() {
                        let at = (line + column) * 3;
                        sum.iter_mut().zip(&self.data[at..at + 3]).for_each(|(sum, part)| *sum += u32::from(*part));
                        count += 1;
                    }
                }
                data.extend(sum.map(|sum| (sum / count.max(1)) as u8));
            }
        }
        Rgb { width, height, data }
    }

    pub(super) fn jpeg(&self) -> Result<Vec<u8>> {
        let (width, height) = (u16::try_from(self.width)?, u16::try_from(self.height)?);
        let mut jpeg = Vec::new();
        Encoder::new(&mut jpeg, QUALITY)
            .encode(&self.data, width, height, ColorType::Rgb)
            .map_err(|why| anyhow!("The picture could not be made: {why}"))?;
        Ok(jpeg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_made_smaller_by_averaging_and_never_larger() {
        let stripes = Rgb { width: 4, height: 2, data: [[0, 0, 0], [200, 100, 50]].repeat(4).concat() };
        let half = stripes.scaled(2);
        assert_eq!((half.width, half.height), (2, 1));
        assert_eq!(half.data, vec![100, 50, 25, 100, 50, 25]);
        assert_eq!(stripes.scaled(8), stripes);
    }

    #[test]
    fn a_picture_becomes_a_jpeg() {
        let jpeg = Rgb { width: 3, height: 2, data: vec![90; 18] }.jpeg().unwrap();
        assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
    }
}
