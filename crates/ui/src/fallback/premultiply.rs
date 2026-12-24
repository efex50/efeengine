//! Records a frame for `Blend::Premultiplied`: the backend's own colours and the glyph atlas
//! (which then holds premultiplied texels) are drawn premultiplied; other textures (straight-alpha
//! images, GPU views) keep the blend mode the painter chose.

use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{Blend, Draw2D, Filter, RectI, Vertex2D};

pub struct Premultiply<'a> {
    to: &'a mut dyn Draw2D,
    atlas: Option<TextureHandle>,
    blend: Blend,
    verts: Vec<Vertex2D>,
}

impl<'a> Premultiply<'a> {
    pub fn new(to: &'a mut dyn Draw2D, atlas: Option<TextureHandle>) -> Self {
        Self { to, atlas, blend: Blend::Alpha, verts: Vec::new() }
    }
}

impl Draw2D for Premultiply<'_> {
    fn set_clip(&mut self, rect: Option<RectI>) {
        self.to.set_clip(rect);
    }

    fn set_blend(&mut self, blend: Blend) {
        self.blend = blend;
    }

    fn set_filter(&mut self, filter: Filter) {
        self.to.set_filter(filter);
    }

    fn triangles(&mut self, texture: Option<TextureHandle>, verts: &[Vertex2D], indices: &[u32]) {
        if texture.is_some() && texture != self.atlas {
            self.to.set_blend(self.blend);
            self.to.triangles(texture, verts, indices);
            return;
        }
        self.verts.clear();
        self.verts.extend(verts.iter().map(|v| {
            let [r, g, b, a] = v.color;
            Vertex2D { color: [r * a, g * a, b * a, a], ..*v }
        }));
        self.to.set_blend(Blend::Premultiplied);
        self.to.triangles(texture, &self.verts, indices);
    }
}
