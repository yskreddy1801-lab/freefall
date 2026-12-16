//! Windows SAPI response narration on its own COM worker.
//! The installed system voice is a trusted OS dependency. No remote TTS
//! request, SSML processing, file input, or model downloads in Freefall.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Speech::{ISpVoice, SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK, SpVoice};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::PCWSTR;

use crate::audio::AudioConsent;
use crate::voice_preview::approved_text;

const MAX_SPEAK: Duration = Duration::from_secs(90);

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: this balances the successful initialization on this worker.
        unsafe { CoUninitialize() };
    }
}

struct Voice(ISpVoice);

impl Drop for Voice {
    fn drop(&mut self) {
        // SAFETY: same COM thread. Purge only this voice's pending utterance.
        // The null text with purge flags stops queued/active speech.
        let _ = unsafe {
            self.0.Speak(
                PCWSTR::null(),
                (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0) as u32,
                None,
            )
        };
    }
}

pub fn speak_local(consent: AudioConsent, text: &str, cancelled: impl Fn() -> bool) -> Result<(), String> {
    let text = approved_text(consent, text)?;
    if cancelled() {
        return Err("response narration cancelled".into());
    }
    // SAFETY: own COM worker, initialized before creating the voice.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(|_| "speech COM initialization failed")?;
    let _apartment = Apartment;
    let voice = Voice(unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_ALL) }.map_err(|_| "system voice unavailable")?);
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    if cancelled() {
        return Err("response narration cancelled".into());
    }
    // SAFETY: NUL-terminated text; explicit non-XML flag, never filename
    // or SSML mode. SAPI owns playback through the installed system voice.
    unsafe {
        voice.0.Speak(
            PCWSTR(wide.as_ptr()),
            (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32,
            None,
        )
    }
    .map_err(|_| "response narration failed")?;
    // SAFETY: the handle is borrowed from the live voice; never close it.
    let event = unsafe { voice.0.SpeakCompleteEvent() };
    if event.is_invalid() {
        return Err("speech completion event unavailable".into());
    }
    let deadline = Instant::now() + MAX_SPEAK;
    loop {
        if cancelled() || Instant::now() >= deadline {
            return Err("response narration cancelled or timed out".into());
        }
        match unsafe { WaitForSingleObject(event, 50) } {
            WAIT_OBJECT_0 => return Ok(()),
            WAIT_TIMEOUT => {}
            _ => return Err("speech completion wait failed".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denial_and_cancel_precede_voice_creation() {
        assert!(speak_local(AudioConsent::Denied, "test", || false).is_err());
        assert!(speak_local(AudioConsent::Approved, "test", || true).is_err());
    }
}
