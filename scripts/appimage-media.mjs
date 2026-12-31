// What the AppImage carries to play films and music (#117). Used by
// build-appimage.mjs and verify-appimage.mjs.
//
// WebKitGTK plays through GStreamer, whose decoders are plugins. Those of the
// user's system do not load in the older GStreamer of the AppImage, so it
// brings its own: the ones for the formats of the player (media.ts), and no
// others, since each brings its libraries along.

/** Ubuntu packages of the plugins below, to install on the build system. */
export const MEDIA_PACKAGES = [
  'gstreamer1.0-plugins-base', 'gstreamer1.0-plugins-good', 'gstreamer1.0-plugins-bad', 'gstreamer1.0-libav',
  'gstreamer1.0-gl', 'gstreamer1.0-alsa', 'gstreamer1.0-pulseaudio',
];

export const MEDIA_PLUGINS = [
  // The pipeline itself, and what WebKitGTK builds it with.
  'app', 'autodetect', 'coreelements', 'debugutilsbad', 'gio', 'interleave', 'opengl', 'playback', 'typefindfunctions',
  // Sound: converting, mixing, the output.
  'alsa', 'audioconvert', 'audiofx', 'audiomixer', 'audiorate', 'audioresample', 'pulseaudio', 'volume',
  // Pictures.
  'deinterlace', 'videoconvert', 'videofilter', 'videorate', 'videoscale',
  // Containers and tags.
  'apetag', 'audioparsers', 'icydemux', 'id3demux', 'isomp4', 'matroska', 'ogg', 'wavparse',
  // Decoders; libav has H.264, HEVC and AAC.
  'flac', 'libav', 'mpg123', 'opus', 'theora', 'vorbis', 'vpx',
].map((name) => `libgst${name}.so`);

/**
 * Left to the user's system: with the PulseAudio client of Ubuntu 22.04 the
 * sound sometimes does not start again after a jump, and since a film follows
 * the clock of its sound, the picture stays still too. Where the system has
 * none, GStreamer uses another output.
 */
export const SYSTEM_LIBRARIES = ['libpulse*'];
