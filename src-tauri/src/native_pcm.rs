use crate::output_backend::{OutputFormat, SampleType};
use std::io::{Read, Seek, SeekFrom};
use symphonia::core::audio::{AudioBufferRef, Signal, SignalSpec};
use symphonia::core::codecs::{
    CodecParameters, CODEC_TYPE_FLAC, CODEC_TYPE_PCM_S16LE, CODEC_TYPE_PCM_S24LE,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Container {
    Wave,
    Flac,
}

pub fn identify(reader: &mut (impl Read + Seek)) -> std::io::Result<Option<Container>> {
    reader.seek(SeekFrom::Start(0))?;
    let mut header = [0; 12];
    let mut count = 0;
    while count < header.len() {
        let n = reader.read(&mut header[count..])?;
        if n == 0 {
            break;
        }
        count += n;
    }
    reader.seek(SeekFrom::Start(0))?;
    Ok(if count >= 4 && &header[..4] == b"fLaC" {
        Some(Container::Flac)
    } else if count == 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WAVE" {
        Some(Container::Wave)
    } else {
        None
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeFormat {
    pub container: Container,
    pub output: OutputFormat,
}

impl NativeFormat {
    pub fn from_spec(
        container: Container,
        params: &CodecParameters,
        spec: SignalSpec,
    ) -> Option<Self> {
        let valid_bits = match (container, params.codec, params.bits_per_sample) {
            (Container::Wave, CODEC_TYPE_PCM_S16LE, Some(16) | None) => 16,
            (Container::Wave, CODEC_TYPE_PCM_S24LE, Some(24) | None) => 24,
            (Container::Flac, CODEC_TYPE_FLAC, Some(16)) => 16,
            (Container::Flac, CODEC_TYPE_FLAC, Some(24)) => 24,
            _ => return None,
        };
        let channels = u16::try_from(spec.channels.count()).ok()?;
        let mask = spec.channels.bits();
        if !matches!((channels, mask), (1, 4) | (2, 3)) {
            return None;
        }
        let output = OutputFormat {
            rate: spec.rate,
            channels,
            channel_mask: Some(mask),
            sample_type: SampleType::Int,
            container_bits: valid_bits,
            valid_bits,
        };
        output.block_align()?;
        Some(Self { container, output })
    }

    pub fn supports(self, device: OutputFormat) -> bool {
        self.output.rate == device.rate
            && self.output.channels == device.channels
            && self.output.channel_mask == device.channel_mask
            && self.output.valid_bits == device.valid_bits
            && device.sample_type == SampleType::Int
            && device.block_align().is_some()
    }

    pub fn unpack(
        self,
        decoded: AudioBufferRef<'_>,
        frames: &mut Vec<[i32; 2]>,
    ) -> Result<(), &'static str> {
        let spec = decoded.spec();
        if spec.rate != self.output.rate || Some(spec.channels.bits()) != self.output.channel_mask {
            return Err("原生 PCM 封包格式改變");
        }
        frames.clear();
        let stereo = self.output.channels == 2;
        for frame in 0..decoded.frames() {
            let sample = |ch| match (&decoded, self.container, self.output.valid_bits) {
                (AudioBufferRef::S16(buffer), Container::Wave, 16) => {
                    Ok(i32::from(buffer.chan(ch)[frame]))
                }
                (AudioBufferRef::S24(buffer), Container::Wave, 24) => Ok(buffer.chan(ch)[frame].0),
                (AudioBufferRef::S32(buffer), Container::Flac, 16) => {
                    let value = buffer.chan(ch)[frame];
                    if value & 0xffff != 0 {
                        return Err("FLAC 樣本對齊錯誤");
                    }
                    Ok(value >> 16)
                }
                (AudioBufferRef::S32(buffer), Container::Flac, 24) => {
                    let value = buffer.chan(ch)[frame];
                    if value & 0xff != 0 {
                        return Err("FLAC 樣本對齊錯誤");
                    }
                    Ok(value >> 8)
                }
                _ => Err("原生 PCM 樣本型別不符"),
            };
            frames.push([sample(0)?, if stereo { sample(1)? } else { 0 }]);
        }
        Ok(())
    }
}

pub fn encode(format: OutputFormat, sample: i32, target: &mut [u8]) -> Result<(), &'static str> {
    let bytes = usize::from(format.container_bits / 8);
    if format.sample_type != SampleType::Int
        || target.len() != bytes
        || !matches!(format.valid_bits, 16 | 24)
        || !matches!((format.valid_bits, bytes), (16, 2 | 4) | (24, 3 | 4))
    {
        return Err("原生 PCM 裝置封裝不符");
    }
    let limit = 1_i32 << (format.valid_bits - 1);
    if !(-limit..limit).contains(&sample) {
        return Err("原生 PCM 樣本超出有效位深");
    }
    let packed = sample << (format.container_bits - format.valid_bits);
    target.copy_from_slice(&packed.to_le_bytes()[..bytes]);
    Ok(())
}

#[cfg(test)]
pub(crate) fn write_marker_wave(path: &std::path::Path, rate: u32, bits: u16, frames: &[[i32; 2]]) {
    let align = bits / 8 * 2;
    let len = frames.len() as u32 * u32::from(align);
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(len + 36).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(align)).to_le_bytes());
    bytes.extend_from_slice(&align.to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&len.to_le_bytes());
    for sample in frames.iter().flatten() {
        bytes.extend_from_slice(&sample.to_le_bytes()[..usize::from(bits / 8)]);
    }
    std::fs::write(path, bytes).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec1_flac_rejects_a_crc_valid_frame_with_different_depth() {
        use symphonia::core::codecs::DecoderOptions;
        use symphonia::core::errors::Error;
        use symphonia::core::formats::Packet;
        use symphonia::core::checksum::Crc8Ccitt;
        use symphonia::core::io::Monitor;

        let mut info = [0u8; 34];
        info[..4].copy_from_slice(&[0, 16, 0, 16]);
        let layout = (48_000_u64 << 44) | (1 << 41) | (15 << 36) | 16;
        info[10..18].copy_from_slice(&layout.to_be_bytes());
        let mut params = CodecParameters::new();
        params.for_codec(CODEC_TYPE_FLAC).with_extra_data(Box::new(info));
        let mut decoder = symphonia::default::get_codecs().make(&params, &DecoderOptions::default()).unwrap();
        // 立體聲 24 位元，封包深度與 16 位元 STREAMINFO 不同。區塊為 16 幀。
        let mut frame = vec![0xff, 0xf8, 0x6a, 0x1c, 0, 15];
        let mut crc = Crc8Ccitt::new(0);
        crc.process_buf_bytes(&frame);
        frame.push(crc.crc());
        let result = decoder.decode(&Packet::new_from_slice(0, 0, 16, &frame));
        assert!(matches!(result, Err(Error::Unsupported("flac: incompatible frame format"))));
    }
    use crate::audio_decode::SymStream;

    fn source_frames(bits: u16) -> Vec<[i32; 2]> {
        let peak = 1_i32 << (bits - 1);
        let mut result = vec![[0, -1], [1, -peak], [peak - 1, 17]];
        result.extend((3..10_000_i32).map(|i| [i, -i]));
        result
    }

    fn check_samples(path: &std::path::Path, bits: u16, expected: &[[i32; 2]], start_ms: i64) {
        let mut file = std::fs::File::open(path).unwrap();
        let mut stream = SymStream::open_native(&mut file, path, start_ms).unwrap();
        let format = stream.native_format().unwrap();
        assert_eq!(format.output.valid_bits, bits);
        for &frame in expected {
            let actual = stream.next_native().unwrap().unwrap();
            assert_eq!(actual, frame);
            let packed = OutputFormat {
                container_bits: 32,
                ..format.output
            };
            for sample in actual {
                let mut bytes = [0; 4];
                encode(packed, sample, &mut bytes).unwrap();
                assert_eq!(i32::from_le_bytes(bytes) >> (32 - bits), sample);
            }
        }
        assert_eq!(stream.next_native().unwrap(), None);
    }

    #[test]
    fn wave_integer_pcm_preserves_valid_bits_and_seek_marker() {
        let dir = tempfile::tempdir().unwrap();
        for bits in [16, 24] {
            let path = dir.path().join(format!("marker-{bits}.wav"));
            let data = source_frames(bits);
            write_marker_wave(&path, 48000, bits, &data);
            check_samples(&path, bits, &data, 0);
            check_samples(&path, bits, &data[96..], 2);
        }
    }

    #[test]
    #[ignore = "需要本機 FFmpeg，從已知樣本產生 FLAC fixture"]
    fn phase_b_flac_integer_pcm_preserves_valid_bits() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = crate::tools::locate("ffmpeg.exe")
            .map(|(path, _, _)| path)
            .unwrap();
        for bits in [16, 24] {
            let wave = dir.path().join(format!("marker-{bits}.wav"));
            let flac = dir.path().join(format!("marker-{bits}.flac"));
            let data = source_frames(bits);
            write_marker_wave(&wave, 48000, bits, &data);
            let mut command = std::process::Command::new(&ffmpeg);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x0800_0000);
            }
            let status = command.args(["-nostdin", "-v", "error", "-i"])
                .arg(&wave)
                .args(["-c:a", "flac"])
                .arg(&flac)
                .status()
                .unwrap();
            assert!(status.success());
            check_samples(&flac, bits, &data, 0);
            check_samples(&flac, bits, &data[96..], 2);
        }
    }
}
