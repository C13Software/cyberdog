//! A framebuffer-only context. A disposable DOM worker needs no OS window,
//! swapchain, IOSurface, or pixels copied back into the desktop process.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use glow::HasContext;
use servo::RenderingContext;
use surfman::{
    Connection, Context, ContextAttributeFlags, ContextAttributes, Device, Error, GLApi, GLVersion,
};
use winit::dpi::PhysicalSize;

pub(crate) struct ActionRenderingContext {
    size: Cell<PhysicalSize<u32>>,
    device: RefCell<Device>,
    context: RefCell<Context>,
    gl: Arc<glow::Context>,
    gleam: Rc<dyn gleam::gl::Gl>,
    framebuffer: glow::NativeFramebuffer,
    color: glow::NativeTexture,
    depth: glow::NativeRenderbuffer,
}

impl ActionRenderingContext {
    pub(crate) fn new(size: PhysicalSize<u32>) -> Result<Self, String> {
        if size.width == 0
            || size.height == 0
            || size.width > 4096
            || size.height > 4096
            || size.width as u64 * size.height as u64 > 8 * 1024 * 1024
        {
            return Err("Temporary renderer viewport exceeds its memory limit".into());
        }
        let connection = Connection::new().map_err(|e| format!("{e:?}"))?;
        let adapter = connection
            .create_software_adapter()
            .map_err(|e| format!("{e:?}"))?;
        let device = connection
            .create_device(&adapter)
            .map_err(|e| format!("{e:?}"))?;
        let api = connection.gl_api();
        let descriptor = device
            .create_context_descriptor(&ContextAttributes {
                version: match api {
                    GLApi::GL => GLVersion::new(3, 2),
                    GLApi::GLES => GLVersion::new(3, 0),
                },
                flags: ContextAttributeFlags::ALPHA
                    | ContextAttributeFlags::DEPTH
                    | ContextAttributeFlags::STENCIL,
            })
            .map_err(|e| format!("{e:?}"))?;
        let mut context = device
            .create_context(&descriptor, None)
            .map_err(|e| format!("{e:?}"))?;
        if let Err(error) = device.make_context_current(&context) {
            let _ = device.destroy_context(&mut context);
            return Err(format!("{error:?}"));
        }
        // The function pointers belong to this context and are used only on its
        // creating thread. No OS surface is needed for a complete framebuffer.
        let gl = unsafe {
            glow::Context::from_loader_function(|name| device.get_proc_address(&context, name))
        };
        let gleam = match api {
            GLApi::GL => unsafe {
                gleam::gl::GlFns::load_with(|name| device.get_proc_address(&context, name))
            },
            GLApi::GLES => unsafe {
                gleam::gl::GlesFns::load_with(|name| device.get_proc_address(&context, name))
            },
        };
        let (framebuffer, color, depth) = unsafe {
            (
                gl.create_framebuffer()?,
                gl.create_texture()?,
                gl.create_renderbuffer()?,
            )
        };
        let result = Self {
            size: Cell::new(size),
            device: RefCell::new(device),
            context: RefCell::new(context),
            gl: Arc::new(gl),
            gleam,
            framebuffer,
            color,
            depth,
        };
        result.allocate(size);
        if unsafe { result.gl.check_framebuffer_status(glow::FRAMEBUFFER) }
            != glow::FRAMEBUFFER_COMPLETE
        {
            return Err("Temporary renderer framebuffer is incomplete".into());
        }
        Ok(result)
    }
    fn allocate(&self, size: PhysicalSize<u32>) {
        // Allocate bounded color/depth attachments owned by this process. They
        // cannot outlive the action because the parent reaps the whole worker.
        unsafe {
            self.gl
                .bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.color));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                size.width as i32,
                size.height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            self.gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(self.color),
                0,
            );
            self.gl
                .bind_renderbuffer(glow::RENDERBUFFER, Some(self.depth));
            self.gl.renderbuffer_storage(
                glow::RENDERBUFFER,
                glow::DEPTH24_STENCIL8,
                size.width as i32,
                size.height as i32,
            );
            self.gl.framebuffer_renderbuffer(
                glow::FRAMEBUFFER,
                glow::DEPTH_STENCIL_ATTACHMENT,
                glow::RENDERBUFFER,
                Some(self.depth),
            );
            self.gl.bind_texture(glow::TEXTURE_2D, None);
            self.gl.bind_renderbuffer(glow::RENDERBUFFER, None);
        }
        self.size.set(size);
    }
}
impl RenderingContext for ActionRenderingContext {
    fn prepare_for_rendering(&self) {
        unsafe {
            self.gl
                .bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
        }
    }
    fn read_to_image(&self, _: servo::DeviceIntRect) -> Option<servo::RgbaImage> {
        None
    }
    fn size(&self) -> PhysicalSize<u32> {
        self.size.get()
    }
    fn resize(&self, size: PhysicalSize<u32>) {
        if self.size.get() != size {
            self.allocate(size)
        }
    }
    fn present(&self) {}
    fn make_current(&self) -> Result<(), Error> {
        self.device
            .borrow()
            .make_context_current(&self.context.borrow())
    }
    fn gleam_gl_api(&self) -> Rc<dyn gleam::gl::Gl> {
        self.gleam.clone()
    }
    fn glow_gl_api(&self) -> Arc<glow::Context> {
        self.gl.clone()
    }
}
impl Drop for ActionRenderingContext {
    fn drop(&mut self) {
        let _ = self.make_current();
        unsafe {
            self.gl.delete_framebuffer(self.framebuffer);
            self.gl.delete_texture(self.color);
            self.gl.delete_renderbuffer(self.depth);
        }
        let _ = self
            .device
            .borrow()
            .destroy_context(&mut self.context.borrow_mut());
    }
}
