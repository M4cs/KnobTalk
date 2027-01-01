use crate::{dsp::power, state::*};
use anyhow::{Result, anyhow, ensure};
use glow::{self as gl, HasContext};
use rustfft::{FftPlanner, num_complex::Complex32};
use std::{
    ffi::CString,
    ptr::{null, null_mut},
    sync::{Arc, atomic::Ordering::SeqCst},
    thread::sleep,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Gdi::*, OpenGL::*},
    Media::{timeBeginPeriod, timeEndPeriod},
    System::LibraryLoader::*,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};
const VERT: &str = "#version 330
out vec2 uv;
void main(){uv=vec2((gl_VertexID<<1)&2,gl_VertexID&2);gl_Position=vec4(2.*uv-1.,0.,1.);}";
fn context() -> Result<gl::Context> {
    unsafe {
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            wide("Static").as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            8,
            8,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        ensure!(!window.is_null());
        let dc = GetDC(window);
        let pf = PIXELFORMATDESCRIPTOR {
            nSize: size_of::<PIXELFORMATDESCRIPTOR>() as _,
            nVersion: 1,
            dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL,
            iPixelType: PFD_TYPE_RGBA,
            cColorBits: 32,
            ..Default::default()
        };
        let format = ChoosePixelFormat(dc, &pf);
        ensure!(format != 0 && SetPixelFormat(dc, format, &pf) != 0);
        let ctx = wglCreateContext(dc);
        ensure!(!ctx.is_null() && wglMakeCurrent(dc, ctx) != 0);
        let module = GetModuleHandleW(wide("opengl32.dll").as_ptr());
        let g = gl::Context::from_loader_function(|s| {
            let name = CString::new(s).unwrap();
            let ptr = name.as_ptr().cast();
            wglGetProcAddress(ptr)
                .or_else(|| GetProcAddress(module, ptr))
                .map_or(null(), |p| p as *const _)
        });
        log(format!(
            "Vortex renderer {}",
            g.get_parameter_string(gl::RENDERER)
        ));
        Ok(g)
    }
}
fn compile(g: &gl::Context, source: &str) -> Result<gl::Program> {
    unsafe {
        let p = g.create_program().map_err(|e| anyhow!(e))?;
        for (kind, src) in [(gl::VERTEX_SHADER, VERT), (gl::FRAGMENT_SHADER, source)] {
            let s = g.create_shader(kind).map_err(|e| anyhow!(e))?;
            g.shader_source(s, src);
            g.compile_shader(s);
            ensure!(
                g.get_shader_compile_status(s),
                "{}",
                g.get_shader_info_log(s)
            );
            g.attach_shader(p, s);
            g.delete_shader(s)
        }
        g.link_program(p);
        ensure!(
            g.get_program_link_status(p),
            "{}",
            g.get_program_info_log(p)
        );
        Ok(p)
    }
}
struct Buffer(gl::Texture, gl::Framebuffer);
struct Fluid {
    g: gl::Context,
    flow: gl::Program,
    ring: gl::Program,
    buf: Vec<Buffer>,
}
impl Fluid {
    fn new() -> Result<Self> {
        unsafe {
            let g = context()?;
            let flow = compile(&g, include_str!("../../flow.frag"))?;
            let ring = compile(&g, include_str!("../../ring.frag"))?;
            let vao = g.create_vertex_array().map_err(|e| anyhow!(e))?;
            g.bind_vertex_array(Some(vao));
            let mut buf = vec![];
            for format in [gl::RGBA16F, gl::RGBA16F, gl::RG16F, gl::RG16F, gl::RGBA8] {
                let t = g.create_texture().map_err(|e| anyhow!(e))?;
                g.bind_texture(gl::TEXTURE_2D, Some(t));
                for (k, v) in [
                    (gl::TEXTURE_MIN_FILTER, gl::LINEAR),
                    (gl::TEXTURE_MAG_FILTER, gl::LINEAR),
                    (gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE),
                    (gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE),
                ] {
                    g.tex_parameter_i32(gl::TEXTURE_2D, k, v as i32)
                }
                let (w, h) = if format == gl::RGBA8 {
                    (512, 512)
                } else {
                    (320, 80)
                };
                g.tex_image_2d(
                    gl::TEXTURE_2D,
                    0,
                    format as _,
                    w,
                    h,
                    0,
                    gl::RGBA,
                    gl::FLOAT,
                    gl::PixelUnpackData::Slice(None),
                );
                let f = g.create_framebuffer().map_err(|e| anyhow!(e))?;
                g.bind_framebuffer(gl::FRAMEBUFFER, Some(f));
                g.framebuffer_texture_2d(
                    gl::FRAMEBUFFER,
                    gl::COLOR_ATTACHMENT0,
                    gl::TEXTURE_2D,
                    Some(t),
                    0,
                );
                ensure!(g.check_framebuffer_status(gl::FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE);
                buf.push(Buffer(t, f))
            }
            let fluid = Self { g, flow, ring, buf };
            fluid.reset();
            Ok(fluid)
        }
    }
    fn reset(&self) {
        unsafe {
            for b in &self.buf {
                self.g.bind_framebuffer(gl::FRAMEBUFFER, Some(b.1));
                self.g.clear(gl::COLOR_BUFFER_BIT)
            }
        }
    }
    fn draw(&self, m: &Meter, dt: f32, opacity: f32, turn: [f32; 4], size: i32, bytes: &mut [u8]) {
        unsafe {
            let g = &self.g;
            for p in [self.ring, self.flow] {
                g.use_program(Some(p));
                let loc = |name| g.get_uniform_location(p, name);
                g.uniform_1_i32(loc("flow").as_ref(), 0);
                g.uniform_1_f32(loc("clock").as_ref(), m.clock);
                g.uniform_1_f32(loc("energy").as_ref(), m.level);
                g.uniform_3_f32_slice(loc("voice").as_ref(), &m.bands);
                if p == self.ring {
                    g.uniform_1_f32(loc("reveal").as_ref(), opacity);
                    g.uniform_4_f32_slice(loc("turn").as_ref(), &turn)
                } else {
                    g.uniform_1_i32(loc("auxiliary").as_ref(), 1);
                    g.uniform_1_f32(loc("dt").as_ref(), dt.min(0.034))
                }
            }
            let pass = g.get_uniform_location(self.flow, "pass");
            let run = |k: i32, src: usize, dst: usize| {
                g.active_texture(gl::TEXTURE0);
                g.bind_texture(gl::TEXTURE_2D, Some(self.buf[src].0));
                g.bind_framebuffer(gl::FRAMEBUFFER, Some(self.buf[dst].1));
                if k >= 0 {
                    g.uniform_1_i32(pass.as_ref(), k)
                }
                g.draw_arrays(gl::TRIANGLES, 0, 3)
            };
            g.viewport(0, 0, 320, 80);
            g.active_texture(gl::TEXTURE1);
            g.bind_texture(gl::TEXTURE_2D, Some(self.buf[0].0));
            run(0, 0, 1);
            run(1, 1, 2);
            for _ in 0..5 {
                run(2, 2, 3);
                run(2, 3, 2)
            }
            g.active_texture(gl::TEXTURE1);
            g.bind_texture(gl::TEXTURE_2D, Some(self.buf[2].0));
            run(3, 1, 0);
            g.use_program(Some(self.ring));
            g.viewport(0, 0, size, size);
            run(-1, 0, 4);
            g.read_pixels(
                0,
                0,
                size,
                size,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                gl::PixelPackData::Slice(Some(bytes)),
            );
        }
    }
}
fn ease(v: &mut f32, target: f32, dt: f32, speed: f32) {
    *v += (target - *v) * (1. - (-dt * speed).exp())
}
struct Meter {
    fft: FftPlanner<f32>,
    bands: [f32; 3],
    clock: f32,
    loud: f32,
    level: f32,
}
impl Meter {
    fn new() -> Self {
        Self {
            fft: FftPlanner::new(),
            bands: [0.; 3],
            clock: 0.,
            loud: 0.035,
            level: 0.,
        }
    }
    fn update(&mut self, x: &[f32], dt: f32) {
        let mut amp = 0.;
        let mut bands = [0.; 3];
        if x.len() >= 32 {
            let rms = (power(x) / x.len() as f32).sqrt();
            self.loud = 0.016f32.max(rms).max(self.loud * (-dt * 0.6).exp());
            amp = ((rms - 0.0015) / self.loud).clamp(0., 1.).powf(0.57);
            if amp > 0. {
                let mut spec: Vec<_> = x
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        Complex32::new(
                            v * (0.5
                                - 0.5
                                    * (std::f32::consts::TAU * i as f32 / (x.len() - 1) as f32)
                                        .cos()),
                            0.,
                        )
                    })
                    .collect();
                self.fft.plan_fft_forward(x.len()).process(&mut spec);
                for (i, z) in spec.iter().enumerate().skip(1).take(70) {
                    bands[if i < 4 {
                        0
                    } else if i < 17 {
                        1
                    } else {
                        2
                    }] += z.norm_sqr()
                }
                let norm = bands.iter().sum::<f32>().sqrt() + 1e-7;
                for (b, k) in bands.iter_mut().zip([1.15, 1.5, 3.2]) {
                    *b = amp * (b.sqrt() * k / norm).min(1.)
                }
            }
        }
        let speed = if amp > self.level { 54. } else { 7.5 };
        ease(&mut self.level, amp, dt, speed);
        for (x, y) in self.bands.iter_mut().zip(bands) {
            ease(x, y, dt, if y > *x { 42. } else { 8. })
        }
        self.clock += dt * (0.67 + 1.36 * self.level + 0.45 * self.bands[2]);
    }
}
pub fn test() -> Result<()> {
    let f = Fluid::new()?;
    let m = Meter::new();
    let mut pixels = vec![0; 96 * 96 * 4];
    let timer = Instant::now();
    for k in 0..120 {
        f.draw(
            &m,
            1. / 60.,
            1.,
            [1., k as f32 / 120., 0., 10.],
            96,
            &mut pixels,
        )
    }
    let n = pixels.chunks_exact(4).filter(|p| p[3] > 32).count();
    ensure!(n > 100 && n < 9000);
    log(format!(
        "120 offscreen dial frames in {} ms, {n} visible pixels",
        timer.elapsed().as_millis()
    ));
    Ok(())
}
fn pump() {
    unsafe {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}
pub fn run(app: Arc<App>) -> Result<()> {
    unsafe {
        let f = Fluid::new()?;
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            wide("Static").as_ptr(),
            wide("KnobTalk voice vortex").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        ensure!(!hwnd.is_null());
        while !app.stopped() {
            pump();
            let take = app.visible();
            let Some(t) = take else {
                sleep(Duration::from_millis(32));
                continue;
            };
            let mon = MonitorFromWindow(t.target.0 as _, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as _,
                ..Default::default()
            };
            ensure!(GetMonitorInfoW(mon, &mut info) != 0);
            let r = info.rcWork;
            let mut dx = 96;
            let mut dy = 96;
            GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let h = (dx as i32).min((r.right - r.left) / 6).clamp(32, 512);
            let pos = POINT {
                x: (r.left + r.right - h) / 2,
                y: r.top + (h + 16) / 32,
            };
            let size = SIZE { cx: h, cy: h };
            let bm = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as _,
                    biWidth: h,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let dc = CreateCompatibleDC(null_mut());
            let mut data = null_mut();
            let bitmap = CreateDIBSection(dc, &bm, DIB_RGB_COLORS, &mut data, null_mut(), 0);
            ensure!(!data.is_null());
            let old = SelectObject(dc, bitmap);
            let pixels = std::slice::from_raw_parts_mut(data.cast::<u8>(), (h * h * 4) as usize);
            let blend = BLENDFUNCTION {
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as _,
                ..Default::default()
            };
            f.reset();
            let mut meter = Meter::new();
            let start = Instant::now();
            let mut prev = start;
            let mut deadline = start;
            let mut count = 0;
            let mut fade = None;
            let mut alpha = 0.;
            let mut turn = [0., 0., 0., t.limit as f32];
            timeBeginPeriod(1);
            while !app.stopped() {
                pump();
                let active = app.visible();
                if active.is_some_and(|x| !Arc::ptr_eq(&x, &t)) {
                    break;
                }
                let now = Instant::now();
                let dt = if count == 0 {
                    1. / 60.
                } else {
                    (now - prev).as_secs_f32().min(0.05)
                };
                prev = now;
                let samples = if t.status() == RECORD {
                    t.meter.lock().unwrap().clone()
                } else {
                    vec![]
                };
                meter.update(&samples, dt);
                let progress = t.progress();
                let result = t.result.load(SeqCst);
                ease(&mut turn[0], if progress > 0. { 1. } else { 0. }, dt, 17.);
                ease(&mut turn[1], progress, dt, 48.);
                if progress >= 1. {
                    turn[1] = 1.
                }
                ease(&mut turn[2], result as f32, dt, 18.);
                if app.visible().is_none() {
                    let (at, base) = *fade.get_or_insert((now, alpha));
                    let u = (((now - at).as_secs_f32() - if result != 0 { 0.36 } else { 0. })
                        / 0.88)
                        .clamp(0., 1.);
                    alpha = base * (1. - u * u * (3. - 2. * u));
                    if u >= 1. {
                        break;
                    }
                } else {
                    fade = None;
                    let a = ((start.elapsed().as_secs_f32() + 0.012) / 0.18).min(1.);
                    alpha = a * (2. - a)
                }
                f.draw(&meter, dt, alpha, turn, h, pixels);
                UpdateLayeredWindow(
                    hwnd,
                    null_mut(),
                    &pos,
                    &size,
                    dc,
                    &POINT::default(),
                    0,
                    &blend,
                    ULW_ALPHA,
                );
                if count % 60 == 0 {
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        pos.x,
                        pos.y,
                        h,
                        h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                count += 1;
                deadline += Duration::from_secs_f64(1. / 60.);
                sleep(deadline.saturating_duration_since(Instant::now()));
                if deadline.elapsed().as_millis() > 16 {
                    deadline = Instant::now()
                }
            }
            timeEndPeriod(1);
            ShowWindow(hwnd, SW_HIDE);
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            log(format!(
                "Voice vortex {count} frames at {:.1} FPS",
                count as f32 / start.elapsed().as_secs_f32()
            ));
        }
        DestroyWindow(hwnd);
        Ok(())
    }
}

#[test]
fn meter() {
    let mut m = Meter::new();
    let wave: Vec<_> = (0..480)
        .map(|i| 0.1 * (i as f32 * std::f32::consts::TAU / 240.).sin())
        .collect();
    for _ in 0..8 {
        m.update(&wave, 1. / 60.)
    }
    assert!(m.level > 0.9 && m.bands[0] > m.bands[2]);
    for _ in 0..45 {
        m.update(&[], 1. / 60.)
    }
    assert!(m.level < 0.02)
}

// Exercise the real layered window and frame pacing without a microphone,
// keyboard input or any access to an editor.
pub fn preview() -> Result<()> {
    let app = App::new();
    let monitor = unsafe { GetForegroundWindow() } as isize;
    let limit = match app.turn_steps() {
        0 => SHORT_STEPS,
        n => n,
    };
    let t = Take::new((monitor, 0), limit);
    let control = app.clone();
    let producer = std::thread::spawn(move || {
        sleep(Duration::from_millis(600));
        *control.current.lock().unwrap() = Some(t.clone());
        let mut feedback = crate::tick::Feedback::new();
        let sound = control.flag(TICKS);
        feedback.update(sound, 0, limit);
        for tick in 0..66 {
            let v = (tick as f32 * 0.18).sin().abs().powi(3);
            *t.meter.lock().unwrap() = (0..480)
                .map(|i| v * 0.08 * (i as f32 * 0.03).sin())
                .collect();
            sleep(Duration::from_millis(16))
        }
        for step in 1..=limit {
            t.steps.store(step, SeqCst);
            feedback.update(sound, step, limit);
            sleep(Duration::from_millis((850 / limit as u64).max(16)));
        }
        feedback.update(false, 0, limit);
        t.result.store(1, SeqCst);
        t.finish(FINISH);
        *control.current.lock().unwrap() = None;
        sleep(Duration::from_millis(1100));
        control.shutdown()
    });
    let result = run(app);
    let _ = producer.join();
    result
}
