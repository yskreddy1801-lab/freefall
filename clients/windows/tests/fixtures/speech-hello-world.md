# Local speech acceptance fixture

`speech-hello-world.pcm` is synthetic, non-personal speech of the original test phrase "Hello world. This is a voice test." Generated offline with FFmpeg's libflite filter using the included `slt` voice, normalized to 24 kHz mono signed 16-bit little-endian PCM. It contains no microphone recording or downloaded audio.

Regenerate with:

```sh
ffmpeg -f lavfi -i 'flite=text=Hello world. This is a voice test.:voice=slt' -ar 24000 -ac 1 -f s16le speech-hello-world.pcm
```

Size: 123600 bytes; duration: 2.575 seconds; SHA-256: `3c8ea7a037b960290917bf9e594f3b66d4ec1be93858b408b583b42952dc318e`.

CI checks for the words "hello" and "world" through the standalone and native-worker inference paths. This is an inference correctness smoke test, not a microphone or accuracy benchmark.
