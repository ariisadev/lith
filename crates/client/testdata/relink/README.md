These are 150 ms of synthesized mono silence, not recorded or third-party audio.
They exercise gapless padding on **decode** without requiring FFmpeg to include
the corresponding optional encoders. To regenerate equivalent fixtures:

    ffmpeg -f lavfi -i anullsrc=r=44100:cl=mono -t 0.15 -c:a libmp3lame -b:a 64k silence.mp3
    ffmpeg -f lavfi -i anullsrc=r=48000:cl=mono -t 0.15 -c:a libopus -b:a 32k silence.opus
