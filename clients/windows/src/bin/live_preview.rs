//! Explicit synthetic Live protocol diagnostic, no actual audio devices.

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-live-preview runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--local-mic" {
        if let Err(error) = local_mic() {
            eprintln!("Local microphone diagnostic: {error}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() == 1 && args[0] == "--local-speaker" {
        if let Err(error) = local_speaker() {
            eprintln!("Local speaker diagnostic: {error}");
            std::process::exit(1);
        }
        return;
    }
    let [flag, python] = args.as_slice() else {
        eprintln!(
            "usage: freefall-live-preview --fixture ABSOLUTE_PYTHON | --local-duplex ABSOLUTE_PYTHON | --local-mic | --local-speaker"
        );
        std::process::exit(2);
    };
    if flag == "--local-duplex" {
        let result = (|| {
            approve(
                "Open the default microphone for five seconds and send audio to the owned local fake LiveAgent? No cloud, screen or files. Use headphones to avoid feedback.",
            )?;
            approve(
                "Play the fake agent's quiet diagnostic tones on the default speakers? This is not real AI speech. Ctrl+C exits.",
            )?;
            freefall_windows::duplex_live::run_local_device(
                std::path::Path::new(python),
                freefall_windows::audio::AudioConsent::Approved,
                freefall_windows::audio::AudioConsent::Approved,
                || false,
            )
        })();
        match result {
            Ok(p) => println!(
                "Local duplex diagnostic completed: {} replies, {} voice packets.",
                p.final_replies, p.voice_frames
            ),
            Err(error) => {
                eprintln!("Local duplex diagnostic: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    if flag != "--fixture" {
        eprintln!("only the synthetic Live fixture is enabled");
        std::process::exit(2);
    }
    match freefall_windows::live_preview::run_fixture(std::path::Path::new(python), || false) {
        Ok(p) => println!(
            "Synthetic Live completed: {} replies, {} voice frames, {} interruptions; no devices used.",
            p.final_replies, p.voice_frames, p.interruptions
        ),
        Err(error) => {
            eprintln!("Live fixture: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(windows)]
fn approve(disclosure: &str) -> Result<(), String> {
    println!("{disclosure} Type YES to approve; anything else cancels.");
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|_| "consent input failed")?;
    if answer.trim() != "YES" {
        return Err("device diagnostic not approved".into());
    }
    Ok(())
}

#[cfg(windows)]
fn local_mic() -> Result<(), String> {
    use freefall_windows::audio::AudioConsent;
    use freefall_windows::win::audio::stream_capture;
    use std::time::Duration;

    approve(
        "Open the default microphone for five seconds? Samples are discarded immediately, only the chunk count is printed. No files, screen, speaker or network. Ctrl+C exits.",
    )?;
    let mut count = 0usize;
    stream_capture(
        AudioConsent::Approved,
        Duration::from_secs(5),
        || false,
        |pcm| {
            if pcm.len() != 4800 {
                return Err("unexpected microphone chunk size".into());
            }
            count += 1;
            Ok(())
        },
    )?;
    if count != 50 {
        return Err("unexpected microphone chunk count".into());
    }
    println!("Local microphone diagnostic completed: {count} chunks of 100 ms; samples discarded.");
    Ok(())
}

#[cfg(windows)]
fn local_speaker() -> Result<(), String> {
    use freefall_windows::audio::AudioConsent;
    use freefall_windows::audio_stream::PlaybackQueue;
    use freefall_windows::win::audio::stream_playback;
    use std::sync::Arc;
    use std::time::Duration;

    approve(
        "Play two quiet synthetic tones with an interruption between them? No microphone, files, screen or network. Ctrl+C exits.",
    )?;
    let queue = Arc::new(PlaybackQueue::default());
    let worker_queue = queue.clone();
    let worker = std::thread::spawn(move || {
        stream_playback(AudioConsent::Approved, &worker_queue, Duration::from_secs(5), || false)
    });
    let feed = (|| {
        let tone = |frequency: f64| {
            (0..2400)
                .flat_map(|i| {
                    let angle = f64::from(i) * frequency * std::f64::consts::TAU / 24000.0;
                    ((angle.sin() * 900.0) as i16).to_le_bytes()
                })
                .collect::<Vec<_>>()
        };
        let first = queue.generation()?.ok_or("playback queue closed")?;
        for _ in 0..15 {
            queue.push(first, tone(440.0))?;
        }
        std::thread::sleep(Duration::from_millis(600));
        let second = queue.interrupt()?;
        std::thread::sleep(Duration::from_millis(200));
        for _ in 0..5 {
            queue.push(second, tone(660.0))?;
        }
        std::thread::sleep(Duration::from_secs(2));
        Ok::<(), String>(())
    })();
    queue.close();
    let result = worker.join().map_err(|_| "speaker worker failed")?;
    feed.and(result)?;
    println!("Local speaker diagnostic completed; verify the audible interruption manually.");
    Ok(())
}
