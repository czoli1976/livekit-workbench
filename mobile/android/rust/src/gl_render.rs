//! Draws I420 frames into an `ANativeWindow` with OpenGL ES 3.
//!
//! The three planes go to the GPU as they come out of the decoder. The shader
//! converts them to RGB and turns the picture by the frame's rotation, so the
//! CPU never touches single pixels.
//!
//! An EGL context can be current on one thread only, and frames arrive on any
//! runtime thread. Each call therefore makes the context current and lets it go
//! before it returns; the caller serializes calls for one renderer.

use std::ffi::{c_char, c_void, CStr};

type EglObject = *mut c_void;

#[link(name = "EGL")]
extern "C" {
    fn eglGetDisplay(native: *mut c_void) -> EglObject;
    fn eglInitialize(display: EglObject, major: *mut i32, minor: *mut i32) -> u32;
    fn eglChooseConfig(
        display: EglObject,
        attributes: *const i32,
        configs: *mut EglObject,
        size: i32,
        count: *mut i32,
    ) -> u32;
    fn eglGetConfigAttrib(display: EglObject, config: EglObject, name: i32, value: *mut i32)
        -> u32;
    fn eglCreateContext(
        display: EglObject,
        config: EglObject,
        share: EglObject,
        attributes: *const i32,
    ) -> EglObject;
    fn eglDestroyContext(display: EglObject, context: EglObject) -> u32;
    fn eglCreateWindowSurface(
        display: EglObject,
        config: EglObject,
        window: *mut c_void,
        attributes: *const i32,
    ) -> EglObject;
    fn eglDestroySurface(display: EglObject, surface: EglObject) -> u32;
    fn eglMakeCurrent(
        display: EglObject,
        draw: EglObject,
        read: EglObject,
        context: EglObject,
    ) -> u32;
    fn eglSwapInterval(display: EglObject, interval: i32) -> u32;
    fn eglSwapBuffers(display: EglObject, surface: EglObject) -> u32;
    fn eglGetError() -> i32;
}

#[link(name = "GLESv3")]
extern "C" {
    fn glCreateShader(kind: u32) -> u32;
    fn glShaderSource(shader: u32, count: i32, text: *const *const c_char, lengths: *const i32);
    fn glCompileShader(shader: u32);
    fn glCreateProgram() -> u32;
    fn glAttachShader(program: u32, shader: u32);
    fn glLinkProgram(program: u32);
    fn glGetProgramiv(program: u32, name: u32, value: *mut i32);
    fn glUseProgram(program: u32);
    fn glGetUniformLocation(program: u32, name: *const c_char) -> i32;
    fn glUniform1i(location: i32, value: i32);
    fn glGenTextures(count: i32, textures: *mut u32);
    fn glActiveTexture(unit: u32);
    fn glBindTexture(target: u32, texture: u32);
    fn glTexParameteri(target: u32, name: u32, value: i32);
    fn glPixelStorei(name: u32, value: i32);
    fn glTexImage2D(
        target: u32,
        level: i32,
        internal: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        kind: u32,
        pixels: *const c_void,
    );
    fn glTexSubImage2D(
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32,
        pixels: *const c_void,
    );
    fn glViewport(x: i32, y: i32, width: i32, height: i32);
    fn glDrawArrays(mode: u32, first: i32, count: i32);
    fn glGetError() -> u32;
}

const EGL_NONE: i32 = 0x3038;
const EGL_NATIVE_VISUAL_ID: i32 = 0x302E;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_RED: u32 = 0x1903;
const GL_R8: i32 = 0x8229;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_LINEAR: i32 = 0x2601;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;

/// One triangle that covers the window; `turn` is the rotation in quarter turns.
const VERTEX: &CStr = c"#version 300 es
uniform int turn;
out vec2 at;
void main() {
    vec2 corner = vec2(float((gl_VertexID & 1) << 1), float(gl_VertexID & 2));
    gl_Position = vec4(corner * 2.0 - 1.0, 0.0, 1.0);
    // From here on (0, 0) is the top left of the screen, like the first row of a plane.
    vec2 p = vec2(corner.x, 1.0 - corner.y);
    if (turn == 1) at = vec2(p.y, 1.0 - p.x);
    else if (turn == 2) at = 1.0 - p;
    else if (turn == 3) at = vec2(1.0 - p.y, p.x);
    else at = p;
}
";

/// BT.601 limited range, the matrix `to_argb` (libyuv) uses.
const FRAGMENT: &CStr = c"#version 300 es
precision highp float;
uniform sampler2D plane_y;
uniform sampler2D plane_u;
uniform sampler2D plane_v;
in vec2 at;
out vec4 color;
void main() {
    float y = 1.1644 * (texture(plane_y, at).r - 0.0627451);
    float u = texture(plane_u, at).r - 0.5019608;
    float v = texture(plane_v, at).r - 0.5019608;
    color = vec4(y + 1.5960 * v, y - 0.3918 * u - 0.8130 * v, y + 2.0172 * u, 1.0);
}
";

/// Borrowed I420 picture.
pub struct Planes<'a> {
    pub width: i32,
    pub height: i32,
    pub data: [&'a [u8]; 3],
    pub strides: [u32; 3],
}

impl Planes<'_> {
    fn plane_size(&self, plane: usize) -> (i32, i32) {
        if plane == 0 {
            (self.width, self.height)
        } else {
            ((self.width + 1) / 2, (self.height + 1) / 2)
        }
    }

    /// Whether every row the GPU will read lies inside its slice.
    fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && (0..3).all(|i| {
                let (w, h) = self.plane_size(i);
                let stride = self.strides[i] as usize;
                stride >= w as usize && self.data[i].len() >= stride * (h as usize - 1) + w as usize
            })
    }

    /// Size on screen once the picture is turned.
    pub fn shown_size(&self, rotation: i32) -> (i32, i32) {
        if quarter_turns(rotation) % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

fn quarter_turns(rotation: i32) -> i32 {
    rotation.rem_euclid(360) / 90
}

/// Program and textures. Every call needs the owning context to be current.
struct Painter {
    turn: i32,
    textures: [u32; 3],
    size: (i32, i32),
}

impl Painter {
    unsafe fn new() -> Result<Self, String> {
        let program = glCreateProgram();
        for (kind, text) in [(0x8B31, VERTEX), (0x8B30, FRAGMENT)] {
            let shader = glCreateShader(kind);
            glShaderSource(shader, 1, &text.as_ptr(), std::ptr::null());
            glCompileShader(shader);
            glAttachShader(program, shader);
        }
        glLinkProgram(program);
        let mut linked = 0;
        glGetProgramiv(program, 0x8B82, &mut linked);
        if linked == 0 {
            return Err("the video shader does not build".into());
        }
        glUseProgram(program);
        let mut textures = [0; 3];
        glGenTextures(3, textures.as_mut_ptr());
        for (i, name) in [c"plane_y", c"plane_u", c"plane_v"].into_iter().enumerate() {
            glUniform1i(glGetUniformLocation(program, name.as_ptr()), i as i32);
            glActiveTexture(GL_TEXTURE0 + i as u32);
            glBindTexture(GL_TEXTURE_2D, textures[i]);
            for (parameter, value) in [
                (0x2801, GL_LINEAR),
                (0x2800, GL_LINEAR),
                (0x2802, GL_CLAMP_TO_EDGE),
                (0x2803, GL_CLAMP_TO_EDGE),
            ] {
                glTexParameteri(GL_TEXTURE_2D, parameter, value);
            }
        }
        glPixelStorei(0x0CF5, 1); // GL_UNPACK_ALIGNMENT
        Ok(Self {
            turn: glGetUniformLocation(program, c"turn".as_ptr()),
            textures,
            size: (0, 0),
        })
    }

    unsafe fn paint(&mut self, picture: &Planes, rotation: i32) -> Result<(), String> {
        let resized = self.size != (picture.width, picture.height);
        for i in 0..3 {
            let (w, h) = picture.plane_size(i);
            glActiveTexture(GL_TEXTURE0 + i as u32);
            glBindTexture(GL_TEXTURE_2D, self.textures[i]);
            if resized {
                glTexImage2D(
                    GL_TEXTURE_2D,
                    0,
                    GL_R8,
                    w,
                    h,
                    0,
                    GL_RED,
                    GL_UNSIGNED_BYTE,
                    std::ptr::null(),
                );
            }
            // GL_UNPACK_ROW_LENGTH: padded rows upload without a packing copy.
            glPixelStorei(0x0CF2, picture.strides[i] as i32);
            glTexSubImage2D(
                GL_TEXTURE_2D,
                0,
                0,
                0,
                w,
                h,
                GL_RED,
                GL_UNSIGNED_BYTE,
                picture.data[i].as_ptr().cast(),
            );
        }
        self.size = (picture.width, picture.height);
        let (w, h) = picture.shown_size(rotation);
        glViewport(0, 0, w, h);
        glUniform1i(self.turn, quarter_turns(rotation));
        glDrawArrays(4, 0, 3);
        match glGetError() {
            0 => Ok(()),
            e => Err(format!("OpenGL error {e:#x}")),
        }
    }
}

pub struct Renderer {
    window: *mut c_void,
    set_geometry: unsafe extern "C" fn(*mut c_void, i32, i32, i32) -> i32,
    display: EglObject,
    config: EglObject,
    format: i32,
    context: EglObject,
    surface: EglObject,
    shown: (i32, i32),
    painter: Option<Painter>,
}

// SAFETY: the context is current only inside `draw`, and `&mut self` keeps
// those calls apart.
unsafe impl Send for Renderer {}

fn egl_error(what: &str) -> String {
    // SAFETY: no arguments.
    format!("{what}: EGL error {:#x}", unsafe { eglGetError() })
}

impl Renderer {
    /// # Safety
    /// `window` must be a valid `ANativeWindow` that outlives the renderer.
    pub unsafe fn new(
        window: *mut c_void,
        set_geometry: unsafe extern "C" fn(*mut c_void, i32, i32, i32) -> i32,
    ) -> Result<Self, String> {
        let display = eglGetDisplay(std::ptr::null_mut());
        // Counts as a no-op when the display is already initialized.
        if display.is_null()
            || eglInitialize(display, std::ptr::null_mut(), std::ptr::null_mut()) == 0
        {
            return Err(egl_error("display"));
        }
        #[rustfmt::skip]
        let wanted = [
            0x3040, 0x40,   // EGL_RENDERABLE_TYPE: OpenGL ES 3
            0x3033, 4,      // EGL_SURFACE_TYPE: window
            0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, // red, green, blue, alpha
            EGL_NONE,
        ];
        let (mut config, mut count) = (std::ptr::null_mut(), 0);
        if eglChooseConfig(display, wanted.as_ptr(), &mut config, 1, &mut count) == 0 || count == 0
        {
            return Err(egl_error("config"));
        }
        let mut format = 0;
        eglGetConfigAttrib(display, config, EGL_NATIVE_VISUAL_ID, &mut format);
        let version = [0x3098, 3, EGL_NONE]; // EGL_CONTEXT_CLIENT_VERSION
        let context = eglCreateContext(display, config, std::ptr::null_mut(), version.as_ptr());
        if context.is_null() {
            return Err(egl_error("context"));
        }
        Ok(Self {
            window,
            set_geometry,
            display,
            config,
            format,
            context,
            surface: std::ptr::null_mut(),
            shown: (0, 0),
            painter: None,
        })
    }

    pub fn draw(&mut self, picture: &Planes, rotation: i32) -> Result<(), String> {
        if !picture.is_valid() {
            return Ok(());
        }
        // SAFETY: the handles belong to `self`, and the planes were checked.
        unsafe {
            let fresh = self.fit(picture.shown_size(rotation))?;
            if eglMakeCurrent(self.display, self.surface, self.surface, self.context) == 0 {
                return Err(egl_error("make current"));
            }
            if fresh {
                // Never wait for the screen: a late frame replaces the queued one.
                eglSwapInterval(self.display, 0);
            }
            let result = self.paint_and_show(picture, rotation);
            let none = std::ptr::null_mut();
            eglMakeCurrent(self.display, none, none, none);
            result
        }
    }

    unsafe fn paint_and_show(&mut self, picture: &Planes, rotation: i32) -> Result<(), String> {
        if self.painter.is_none() {
            self.painter = Some(Painter::new()?);
        }
        if let Some(painter) = &mut self.painter {
            painter.paint(picture, rotation)?;
        }
        if eglSwapBuffers(self.display, self.surface) == 0 {
            return Err(egl_error("swap"));
        }
        Ok(())
    }

    /// Gives the window buffers of the picture's size; the display hardware
    /// scales them to the view. Returns whether the surface is new.
    unsafe fn fit(&mut self, shown: (i32, i32)) -> Result<bool, String> {
        if !self.surface.is_null() && shown == self.shown {
            return Ok(false);
        }
        self.drop_surface();
        if (self.set_geometry)(self.window, shown.0, shown.1, self.format) != 0 {
            return Err("the window refused the picture size".into());
        }
        self.surface =
            eglCreateWindowSurface(self.display, self.config, self.window, [EGL_NONE].as_ptr());
        if self.surface.is_null() {
            return Err(egl_error("surface"));
        }
        self.shown = shown;
        Ok(true)
    }

    unsafe fn drop_surface(&mut self) {
        if !self.surface.is_null() {
            eglDestroySurface(self.display, self.surface);
            self.surface = std::ptr::null_mut();
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // SAFETY: neither is current outside `draw`. The context takes its
        // program and textures with it. The display stays: others share it.
        unsafe {
            self.drop_surface();
            eglDestroyContext(self.display, self.context);
        }
    }
}
