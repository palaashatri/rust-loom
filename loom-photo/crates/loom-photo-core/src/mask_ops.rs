//! Layer mask removal helper for `PhotoCanvas`.

impl crate::PhotoCanvas {
    /// Removes an attached mask from a layer, returning `true` if a mask existed.
    pub fn remove_layer_mask(&mut self, layer_id: &str) -> bool {
        self.layer_masks.remove(layer_id).is_some()
    }
}
