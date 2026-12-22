//! Checked channel counts shared by HAL enumeration and native output opening.
use audio_types::{BackendError, Format};

pub(crate) fn count(counts: impl IntoIterator<Item = u32>) -> Result<u16, BackendError> {
    let mut total = 0u32;
    for count in counts {
        total = total
            .checked_add(count)
            .ok_or_else(|| BackendError::Os("The output has too many channels.".into()))?;
    }
    if total == 0 || total > u16::MAX as u32 {
        return Err(BackendError::Os(
            "The output returned an invalid channel count.".into(),
        ));
    }
    Ok(total as u16)
}

pub(crate) fn native(streams: &[Format], channels: u16) -> Result<Format, BackendError> {
    if channels == 0 || channels > 32 {
        return Err(BackendError::Os(
            "This backend can open between 1 and 32 output channels.".into(),
        ));
    }
    let Some(first) = streams.first() else {
        return Err(BackendError::Os("The output has no audio stream.".into()));
    };
    if streams.iter().any(|f| f.sample_rate != first.sample_rate)
        || count(streams.iter().map(|f| f.channels as u32))? != channels
    {
        return Err(BackendError::Os(
            "The output streams do not share one native format.".into(),
        ));
    }
    Ok(Format {
        sample_rate: first.sample_rate,
        channels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_all_native_buffers_and_rejects_inconsistent_streams() {
        for counts in [vec![1], vec![1, 1], vec![2, 2, 2], vec![8]] {
            assert_eq!(
                count(counts.iter().copied()).unwrap(),
                counts.iter().sum::<u32>() as u16
            );
        }
        assert!(count([]).is_err());
        assert_eq!(count([32, 32]).unwrap(), 64);
        assert!(native(
            &[Format {
                channels: 64,
                ..Format::DEFAULT
            }],
            64
        )
        .is_err());
        assert!(count([u16::MAX as u32, 1]).is_err());
        assert!(count([u32::MAX, 1]).is_err());
        let mono = Format {
            sample_rate: 48_000,
            channels: 1,
        };
        assert_eq!(native(&[mono, mono], 2).unwrap(), Format::DEFAULT);
        assert!(native(&[mono], 2).is_err());
        assert!(native(
            &[
                mono,
                Format {
                    sample_rate: 44_100,
                    ..mono
                }
            ],
            2
        )
        .is_err());
    }
}
