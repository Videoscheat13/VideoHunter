//! Lyd ud af højttalerne gennem Windows' egen waveOut.

pub const RATE: usize = 48_000;
/// Et stykke lyd: 25 ms i stereo.
pub const CHUNK: usize = RATE / 40 * 2;
pub const CHUNK_TIME: f64 = 0.025;
/// Så meget er på vej til højttalerne ad gangen. Lidt, så pause og slukning kan høres med det samme.
const BLOCKS: usize = 5;

#[cfg(not(test))]
pub use windows::Speaker;
#[cfg(test)]
pub use pretend::Speaker;

#[cfg_attr(test, allow(dead_code))]
mod windows {
    use super::*;
    use std::ptr::{null_mut, read_volatile};

    #[repr(C)]
    struct Format {
        tag: u16,
        channels: u16,
        rate: u32,
        bytes: u32,
        align: u16,
        bits: u16,
        extra: u16,
    }

    #[repr(C)]
    struct Header {
        data: *mut i16,
        length: u32,
        recorded: u32,
        user: usize,
        flags: u32,
        loops: u32,
        next: *mut Header,
        reserved: usize,
    }

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveOutOpen(out: *mut isize, device: u32, format: *const Format, callback: usize, user: usize, flags: u32) -> u32;
        fn waveOutPrepareHeader(out: isize, header: *mut Header, size: u32) -> u32;
        fn waveOutUnprepareHeader(out: isize, header: *mut Header, size: u32) -> u32;
        fn waveOutWrite(out: isize, header: *mut Header, size: u32) -> u32;
        fn waveOutReset(out: isize) -> u32;
        fn waveOutClose(out: isize) -> u32;
    }

    const SIZE: u32 = size_of::<Header>() as u32;
    const DONE: u32 = 1;

    /// Hører til den tråd, der åbnede den. Blokkene er rå pegere, fordi Windows læser i dem imens.
    pub struct Speaker {
        out: isize,
        blocks: Vec<*mut Header>,
    }

    impl Speaker {
        /// `None`: der er ingen højttalere.
        pub fn open() -> Option<Self> {
            let format = Format { tag: 1, channels: 2, rate: RATE as u32, bytes: RATE as u32 * 4, align: 4, bits: 16, extra: 0 };
            let mut out = 0;
            // SAFETY: format og out lever under hele kaldet; u32::MAX er "den valgte højttaler", 0 er "intet kald tilbage".
            if unsafe { waveOutOpen(&mut out, u32::MAX, &format, 0, 0, 0) } != 0 {
                return None;
            }
            let mut speaker = Self { out, blocks: vec![] };
            for _ in 0..BLOCKS {
                let data = Box::into_raw(Box::new([0i16; CHUNK])).cast::<i16>();
                let header = Box::into_raw(Box::new(Header { data, length: CHUNK as u32 * 2, recorded: 0, user: 0, flags: 0, loops: 0, next: null_mut(), reserved: 0 }));
                // SAFETY: blokken bliver liggende, til den er meldt fri i drop.
                unsafe {
                    waveOutPrepareHeader(out, header, SIZE);
                    (*header).flags |= DONE;
                }
                speaker.blocks.push(header);
            }
            Some(speaker)
        }

        fn free(&self) -> impl Iterator<Item = *mut Header> + '_ {
            // SAFETY: blokkene lever lige så længe som self; Windows ændrer flaget, derfor volatile.
            self.blocks.iter().copied().filter(|h| unsafe { read_volatile(&raw const (**h).flags) } & DONE != 0)
        }

        /// Hvor mange sekunder der går, før det næste stykke kan høres.
        pub fn queued(&self) -> f64 {
            // Windows' egen mixer lægger lidt til.
            (BLOCKS - self.free().count()) as f64 * CHUNK_TIME + 0.03
        }

        pub fn room(&self) -> bool {
            self.free().next().is_some()
        }

        pub fn write(&mut self, pcm: &[i16; CHUNK]) {
            let Some(h) = self.free().next() else { return };
            // SAFETY: blokken er fri, så Windows læser ikke i den, og data har plads til CHUNK tal.
            unsafe {
                std::ptr::copy_nonoverlapping(pcm.as_ptr(), (*h).data, CHUNK);
                (*h).flags &= !DONE;
                if waveOutWrite(self.out, h, SIZE) != 0 {
                    (*h).flags |= DONE;
                }
            }
        }
    }

    impl Drop for Speaker {
        fn drop(&mut self) {
            // SAFETY: efter reset er alle blokke givet tilbage, og så må de frigives.
            unsafe {
                waveOutReset(self.out);
                for h in self.blocks.drain(..) {
                    if waveOutUnprepareHeader(self.out, h, SIZE) == 0 {
                        drop(Box::from_raw((*h).data.cast::<[i16; CHUNK]>()));
                        drop(Box::from_raw(h));
                    }
                }
                waveOutClose(self.out);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::{Duration, Instant};

        /// Spiller stilhed i de rigtige højttalere og måler, at den bliver brugt i den rigtige fart.
        #[test]
        #[ignore]
        fn net_hoejttaleren_holder_takten() {
            let mut s = Speaker::open().expect("højttaler");
            let begun = Instant::now();
            for _ in 0..80 {
                while !s.room() {
                    std::thread::sleep(Duration::from_millis(2));
                    assert!(begun.elapsed().as_secs() < 10, "blokkene kommer ikke tilbage");
                }
                s.write(&[0; CHUNK]);
            }
            let took = begun.elapsed().as_secs_f64();
            assert!((1.6..2.4).contains(&took), "2 s lyd tog {took:.2} s");
        }
    }
}

/// Til testene: siger ikke noget, men husker, hvornår lyden ville kunne høres.
#[cfg(test)]
pub mod pretend {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Hvornår hvert stykke kan høres, og hvor kraftigt det er.
    pub static HEARD: Mutex<Vec<(Instant, i16)>> = Mutex::new(Vec::new());

    pub struct Speaker(Instant);

    impl Speaker {
        pub fn open() -> Option<Self> {
            Some(Self(Instant::now()))
        }
        pub fn queued(&self) -> f64 {
            self.0.saturating_duration_since(Instant::now()).as_secs_f64()
        }
        pub fn room(&self) -> bool {
            self.queued() < (BLOCKS - 1) as f64 * CHUNK_TIME
        }
        pub fn write(&mut self, pcm: &[i16; CHUNK]) {
            let at = self.0.max(Instant::now());
            HEARD.lock().unwrap().push((at, pcm.iter().map(|s| s.saturating_abs()).max().unwrap()));
            self.0 = at + Duration::from_secs_f64(CHUNK_TIME);
        }
    }
}
