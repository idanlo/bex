use crate::bound::Clip;
use crate::{Renderer, convert_fill_rule};
use hayro_interpret::FillRule;
use kurbo::{Affine, BezPath, Rect};

impl Renderer<'_> {
    pub(super) fn push_clip_path_inner(&mut self, clip_path: &BezPath, fill: FillRule) {
        let old_transform = *self.ctx.transform();

        self.ctx.set_fill_rule(convert_fill_rule(fill));
        self.ctx.set_transform(Affine::IDENTITY);
        self.ctx.push_clip_path(clip_path);

        self.ctx.set_transform(old_transform);
    }

    // Bex: both remember the clip, so that it can be brought back.
    pub(super) fn clip_to_path(&mut self, path: BezPath, fill: FillRule) {
        self.push_clip_path_inner(&path, fill);
        self.clips.push(Clip::Path(path, fill));
    }

    pub(super) fn clip_to_rect(&mut self, rect: Rect, transform: Affine) {
        self.ctx.set_fill_rule(convert_fill_rule(FillRule::NonZero));
        self.ctx.set_transform(transform);
        self.ctx.push_clip_rect(&rect);
        self.clips.push(Clip::Rect(rect, transform));
    }

    pub(super) fn pop_clip(&mut self) {
        self.ctx.pop_clip();
    }
}
