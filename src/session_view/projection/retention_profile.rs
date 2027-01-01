use super::LiveProjection;

impl LiveProjection {
    pub(crate) fn retention_profile(&self) -> serde_json::Value {
        let view = match &self.published_output {
            Some(output) => output.ready.get(),
            None => self.published_seed.as_ref(),
        }
        .and_then(|seed| seed.display.get())
        .and_then(|value| value.as_ref().ok());
        serde_json::json!({
            "published_views": usize::from(self.published_seed.is_some()),
            "materialized_views": usize::from(view.is_some()),
            "subscribers": self.subscribers.len(),
            "version": self.cursor.get(),
        })
    }
}
