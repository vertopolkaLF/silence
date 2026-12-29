//! Process loopback isolates the selected renderer, including child processes.
//! Samples go straight into the local speech detector, never to disk.
use crate::{SpeechDetector, VOICE_FRAME_SAMPLES, VOICE_SAMPLE_RATE};
use anyhow::{Result, anyhow};
use std::{mem::ManuallyDrop, sync::mpsc, time::Duration};
use windows::{
    Win32::Media::Audio::*,
    core::{HRESULT, Interface, PROPVARIANT, imp, implement},
};

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Completion(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Completion_Impl {
    fn ActivateCompleted(
        &self,
        _: Option<&IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

fn activate(pid: u32) -> Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let (tx, rx) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Completion(tx).into();
    unsafe {
        // VT_BLOB borrows stack storage for the call. PropVariantClear must
        // never free it. Windows copies the activation parameters.
        let mut raw: imp::PROPVARIANT = std::mem::zeroed();
        raw.Anonymous.Anonymous.vt = windows::Win32::System::Variant::VT_BLOB.0;
        raw.Anonymous.Anonymous.Anonymous.blob = imp::BLOB {
            cbSize: size_of_val(&params) as u32,
            pBlobData: std::ptr::from_mut(&mut params).cast(),
        };
        let variant = ManuallyDrop::new(PROPVARIANT::from_raw(raw));
        let op = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*variant),
            &handler,
        )?;
        rx.recv_timeout(Duration::from_millis(500))?;
        let mut hr = HRESULT::default();
        let mut interface = None;
        op.GetActivateResult(&mut hr, &mut interface)?;
        hr.ok()?;
        Ok(interface
            .ok_or_else(|| anyhow!("missing loopback client"))?
            .cast()?)
    }
}

pub(super) struct Speech {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    detector: SpeechDetector,
    samples: Vec<f32>,
}

impl Speech {
    pub fn open(pid: u32) -> Result<Self> {
        let client = activate(pid)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: VOICE_SAMPLE_RATE as u32,
            nAvgBytesPerSec: VOICE_SAMPLE_RATE as u32 * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                2_000_000,
                0,
                &format,
                None,
            )?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self {
                client,
                capture,
                detector: SpeechDetector::new(),
                samples: Vec::with_capacity(VOICE_FRAME_SAMPLES),
            })
        }
    }

    pub fn poll(&mut self) -> windows::core::Result<bool> {
        let mut speech = false;
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags) = (0, 0);
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let silence = data.is_null() || flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                for i in 0..frames as usize {
                    let value = if silence {
                        0.0
                    } else {
                        data.cast::<i16>().add(i).read_unaligned() as f32 / 32768.
                    };
                    self.samples.push(value);
                    if self.samples.len() == VOICE_FRAME_SAMPLES {
                        speech |= self
                            .detector
                            .process_frame(&self.samples, crate::voice_now_ms());
                        self.samples.clear();
                    }
                }
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(speech)
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires Windows process loopback"]
fn open_own_process() {
    let _com = crate::ComApartment::join_mta().unwrap();
    let mut stream = Speech::open(std::process::id()).unwrap();
    std::thread::sleep(Duration::from_millis(65));
    assert!(!stream.poll().unwrap());
}
