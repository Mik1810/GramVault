/**
 * The silk of the opening: three pieces of cloth, each a thin surface with
 * particles on it, that part over the logo and then over the window. Some
 * particles leave the cloth and make the logo. The graphics card works out
 * every place from the time alone; the processor only asks for each frame.
 */
import icon from '../icons/icon.png';
import { drawnByProcessor, LEAVES, pace, tooSlow } from './opening';

/** Side of the logo, and how far above the middle its centre is, in CSS pixels (the same in styles.css). */
const LOGO = 132;
const RAISED = 44;
const PARTICLES = 70000;
/** Points of the surface along and across each piece of cloth. */
const ALONG = 280;
const ACROSS = 14;

const CLOTH = `
uniform highp float time, aspect, height, leave, ratio;
// Blue in the shade, its own colour in the light.
vec3 dyed(float k, float light) {
  vec3 deep = vec3(.03, .20, 1.), sky = vec3(.08, .60, 1.), mint = vec3(.22, .95, .88);
  vec3 c = k < .55 ? mix(deep, sky, k / .55) : mix(sky, mint, (k - .55) / .45);
  return c * mix(vec3(.22, .60, 1.05), vec3(1.), smoothstep(.05, .5, light));
}
// u along the cloth, v across it, b which piece: one above, one below, one behind the logo.
// lay is how the cloth is turned there.
vec2 cloth(float u, float v, float b, out vec2 lay) {
  float open = smoothstep(.15, 1.95, time), x = (u * 2. - 1.) * aspect * 1.08, phase = b * 2.3;
  float side = b < .5 ? 1. : b < 1.5 ? -1. : 0., inside = exp(-x * x * .9), gap = max(.50, 312. / height) * open;
  float y = side * (gap * inside + 1.5 * leave * leave)
    + (.21 * sin(x * 1.05 + time * .33 + phase) + .07 * sin(x * 2.3 - time * .26 + phase * 1.7)) * (1. - .75 * inside * open * abs(side));
  float turn = x * 1.35 + time * .24 + phase * 1.4 + .8 * sin(x * .8 - time * .21 + phase);
  float wide = v * (.17 + .07 * sin(x * .8 - time * .19 + phase)), curl = .045 * sin(v * 2.6 + x * 1.9 + time * .45 + phase);
  lay = vec2(cos(turn), sin(turn));
  return vec2(x, y + wide * lay.x + curl * lay.y);
}
float tone(float u, float v, float b) { return .56 + .44 * sin((u * 2. - 1.) * aspect * .9 - time * .2 + b * 1.6 + v * .8); }
// Light on it: where it is seen on edge, and the sheen.
vec2 lit(vec2 lay, float sharp) { return vec2(pow(1. - abs(lay.x), 2.), pow(abs(dot(lay, vec2(.6216, .7833))), sharp)); }
// A light that runs along it: the sign that something is still going on.
float glint(float u, float b) { return pow(.5 + .5 * cos((u * 2. - 1.) * aspect * 1.25 + b * 2.1 - time * 1.5), 8.); }
// How much of it shows: at first it covers the middle, then it clears it for the logo and its text,
// and for the wider line of a long wait.
float shown(vec2 p, float b) {
  vec2 spot = p * height * .5;
  float away = smoothstep(.55, b > 1.5 ? 3.2 : 1.25, length(spot / vec2(175., 125.)));
  float line = mix(1., smoothstep(.7, 1.5, length((spot + vec2(0., 80.)) / vec2(210., 48.))), .9 * smoothstep(5., 6., time));
  return mix(mix(.9, .08, smoothstep(.25, 1.3, time)), 1., away) * line * min(1., time * 1.6) * (b > 1.5 ? .7 * (1. - leave) : 1.);
}
`;

/** The surface: thin, brighter where it turns to the light, with fine threads. */
const SURFACE = [`
attribute vec3 spot;
varying vec3 at;
varying vec2 place, laid;
${CLOTH}
void main() {
  place = cloth(spot.x, spot.y, spot.z, laid);
  at = spot;
  gl_Position = vec4(place.x / aspect, place.y, 0., 1.);
}`, `#extension GL_OES_standard_derivatives : enable
precision highp float;
varying vec3 at;
varying vec2 place, laid;
${CLOTH}
void main() {
  vec2 light = lit(normalize(laid + 1e-5), 14.);
  float run = glint(at.x, at.z), lines = at.y * 16., wide = fwidth(lines);
  float line = (1. - smoothstep(0., .07 + wide, abs(fract(lines) - .5))) * (1. - smoothstep(.25, .7, wide));
  float a = (.035 + .17 * light.x + .30 * light.y + .06 * run + .12 * line * (.4 + light.y + .5 * run)) * smoothstep(1., .78, abs(at.y)) * shown(place, at.z);
  // A grain finer than one step of colour, so that no bands show in the dark.
  float grain = fract(52.9829 * fract(dot(gl_FragCoord.xy, vec2(.06711, .00584)))) - .5;
  gl_FragColor = vec4(dyed(tone(at.x, at.y, at.z), a * 1.6) * a + grain / 255., a);
}`];

/** Particles on it; some leave it to make the logo, the nearest first, and go out once the logo itself is there. */
const DUST = [`
attribute vec4 seed;
attribute vec2 home;
attribute vec3 tint;
varying vec3 color;
varying float alpha;
${CLOTH}
void main() {
  float b = floor(seed.w * 2.999), g = seed.y * 2. - 1., u = fract(seed.x + time * .006 * (1. + b * .4)), loose = pow(fract(seed.w * 97.3), 5.);
  vec2 lay, p = cloth(u, g * (.72 + .5 * g * g), b, lay) + loose * .13 * vec2(sin(seed.z * 40. + time * .5), cos(seed.z * 57. - time * .4));
  vec2 light = lit(lay, 10.);
  float size = .9 + 2.2 * pow(seed.z, 9.);
  color = mix(dyed(tone(u, g, b), .25 * light.x + light.y), vec3(.85, 1., 1.), light.y * .35);
  alpha = (.18 + .26 * light.x + .55 * light.y + .30 * glint(u, b)) * (1. - .45 * abs(g)) * (1. - .5 * loose) * shown(p, b);
  if (home.x < 5.) {
    vec2 middle = vec2(0., ${(RAISED * 2).toFixed(1)} / height), from = p - middle, goal = home * ${LOGO.toFixed(1)} / height;
    float at = smoothstep(0., 1.05, time - .1 - .45 * min(1., length(from) / aspect));
    at = 1. - (1. - at) * (1. - at);
    float turn = 1.4 * sin(at * 3.14159) / (1. + 4. * dot(from, from));
    p = middle + mix(mat2(cos(turn), sin(turn), -sin(turn), cos(turn)) * from, goal, at);
    color = mix(color, tint, at);
    alpha = mix(alpha, .75, at) * (1. - smoothstep(1.4, 1.9, time));
    size = mix(size, 1.5, at);
  }
  gl_Position = vec4(p.x / aspect, p.y, 0., 1.);
  gl_PointSize = size * ratio * 1.25;
}`, `
precision mediump float;
varying vec3 color;
varying float alpha;
void main() {
  float a = alpha * smoothstep(1., .25, length(gl_PointCoord - .5) * 2.);
  gl_FragColor = vec4(color * a, a);
}`];

/** Side of the picture the logo is read from. */
const SIDE = 512;
/** The points stay this far inside the outline, in its pixels: a particle is
    wide, and would show past the logo's own clean edge. */
const INSIDE = 7;

/** A point of the logo: its place, from -1 to 1, and its colour. */
type Point = [x: number, y: number, red: number, green: number, blue: number];

/** The light around the logo, on a picture three times its side. */
function drawHalo(logo: HTMLCanvasElement): string {
  const canvas = document.createElement('canvas');
  const side = canvas.width = canvas.height = LOGO * 3;
  const size = LOGO * .9;
  const context = canvas.getContext('2d', { willReadFrequently: true });
  if (!context) throw new Error('no canvas');
  context.shadowColor = '#2caaff6c';
  context.shadowBlur = 58;
  // The shadow alone: the logo that makes it is drawn out of the picture.
  context.shadowOffsetX = side * 2;
  context.drawImage(logo, (side - size) / 2 - side * 2, (side - size) / 2, size, size);
  return canvas.toDataURL();
}

/**
 * The logo without its dark tile, the light around it, and points on it. The
 * light is a picture and not a CSS shadow because WebKitGTK (Linux) can hang
 * on that filter, and the whole window with it.
 */
export async function readLogo(): Promise<{ picture: string; halo: string; points: Point[] }> {
  const image = new Image();
  image.src = icon;
  await image.decode();
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = SIDE;
  const context = canvas.getContext('2d', { willReadFrequently: true });
  if (!context) throw new Error('no canvas');
  context.drawImage(image, 0, 0, SIDE, SIDE);
  const pixels = context.getImageData(0, 0, SIDE, SIDE);
  const { data } = pixels;
  // The tile is dark, the logo is not.
  const solid = new Float32Array(SIDE * SIDE);
  for (let n = 0; n < solid.length; n += 1) {
    const at = n * 4;
    solid[n] = Math.min(1, Math.max(0, (Math.max(data[at], data[at + 1], data[at + 2]) - 62) / 70)) * data[at + 3] / 255;
  }
  const around = Array.from({ length: 12 }, (_, n) => {
    const turn = n * Math.PI / 6;
    return Math.round(Math.sin(turn) * INSIDE) * SIDE + Math.round(Math.cos(turn) * INSIDE);
  });
  const points: Point[] = [];
  for (let n = 0; n < solid.length; n += 1) {
    const at = n * 4;
    if (solid[n] === 1 && around.every((step) => solid[n + step] === 1)) {
      points.push([(n % SIDE) / (SIDE / 2) - 1, 1 - Math.floor(n / SIDE) / (SIDE / 2), data[at] / 255, data[at + 1] / 255, data[at + 2] / 255]);
    }
    data[at + 3] = solid[n] * 255;
  }
  context.putImageData(pixels, 0, 0);
  return { picture: canvas.toDataURL(), halo: drawHalo(canvas), points };
}

/**
 * Draws the silk until the returned function is called; null when this PC has
 * no graphics card to do it, and `giveUp` when the card turns out too slow.
 * `left` is when the opening began to give way, on the page's clock.
 */
export function drawSilk(canvas: HTMLCanvasElement, points: Point[], left: { readonly current: number | null }, giveUp: () => void): (() => void) | null {
  const gl = canvas.getContext('webgl', { antialias: true, powerPreference: 'low-power', failIfMajorPerformanceCaveat: true });
  if (!gl || !gl.getExtension('OES_standard_derivatives')) return null;
  const card = gl.getExtension('WEBGL_debug_renderer_info');
  if (card && drawnByProcessor(String(gl.getParameter(card.UNMASKED_RENDERER_WEBGL)))) return null;

  /** A program with its points, `stride` numbers each; returns what makes it current, with this frame's values. */
  const layer = ([vertex, fragment]: string[], numbers: Float32Array<ArrayBuffer>, stride: number, parts: [name: string, size: number, from: number][]) => {
    const program = gl.createProgram();
    for (const [type, text] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]] as const) {
      const shader = gl.createShader(type);
      if (!shader) return null;
      gl.shaderSource(shader, text);
      gl.compileShader(shader);
      gl.attachShader(program, shader);
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null;
    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, numbers, gl.STATIC_DRAW);
    const places = parts.map(([name, size, from]) => [gl.getAttribLocation(program, name), size, from] as const);
    const uniforms = ['time', 'aspect', 'height', 'leave', 'ratio'].map((name) => gl.getUniformLocation(program, name));
    return (...values: [time: number, aspect: number, height: number, leave: number, ratio: number]) => {
      gl.useProgram(program);
      uniforms.forEach((uniform, n) => gl.uniform1f(uniform, values[n]));
      gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
      for (const [place, size, from] of places) {
        gl.enableVertexAttribArray(place);
        gl.vertexAttribPointer(place, size, gl.FLOAT, false, stride * 4, from * 4);
      }
    };
  };

  const grid: number[] = [];
  const triangles: number[] = [];
  for (let b = 0; b < 3; b += 1) for (let i = 0; i <= ALONG; i += 1) for (let j = 0; j <= ACROSS; j += 1) {
    const at = grid.length / 3;
    grid.push(i / ALONG, j / ACROSS * 2 - 1, b);
    if (i < ALONG && j < ACROSS) triangles.push(at, at + 1, at + ACROSS + 1, at + 1, at + ACROSS + 2, at + ACROSS + 1);
  }
  const seeds = new Float32Array(PARTICLES * 9);
  for (let n = 0; n < PARTICLES; n += 1) {
    // One in six makes the logo; the others have no place in it.
    const point = n < PARTICLES * .16 ? points[Math.floor(Math.random() * points.length)] : [9, 9, 0, 0, 0];
    seeds.set([Math.random(), Math.random(), Math.random(), Math.random(), ...point], n * 9);
  }
  const surface = layer(SURFACE, new Float32Array(grid), 3, [['spot', 3, 0]]);
  const dust = layer(DUST, seeds, 9, [['seed', 4, 0], ['home', 2, 4], ['tint', 3, 6]]);
  if (!surface || !dust) return null;
  gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array(triangles), gl.STATIC_DRAW);
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.ONE, gl.ONE);

  // The clock starts with the first frame shown: the window may still be hidden before it.
  let start = 0;
  let painted = 0;
  let frame = 0;
  const paint = () => {
    const now = performance.now();
    start ||= now;
    painted += 1;
    if (tooSlow(painted, now - start)) { giveUp(); return; }
    const ratio = Math.min(window.devicePixelRatio || 1, 1.5);
    const height = canvas.clientHeight;
    const wide = Math.round(canvas.clientWidth * ratio);
    const high = Math.round(height * ratio);
    if (canvas.width !== wide || canvas.height !== high) { canvas.width = wide; canvas.height = high; }
    const leave = left.current === null ? 0 : Math.min(1, (now - left.current) / 1000 / LEAVES.silk);
    const values = [pace((now - start) / 1000), wide / high, height, leave, ratio] as const;
    gl.viewport(0, 0, wide, high);
    gl.clear(gl.COLOR_BUFFER_BIT);
    surface(...values);
    gl.drawElements(gl.TRIANGLES, triangles.length, gl.UNSIGNED_SHORT, 0);
    dust(...values);
    gl.drawArrays(gl.POINTS, 0, PARTICLES);
    frame = requestAnimationFrame(paint);
  };
  frame = requestAnimationFrame(paint);
  return () => {
    cancelAnimationFrame(frame);
    // The card gets its memory back at once, not when the page is tidied up.
    gl.getExtension('WEBGL_lose_context')?.loseContext();
  };
}
