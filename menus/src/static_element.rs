use fontfile::FontSize;
use global_settings::{lang::LanguageString, ThemedColor, PB_GLOBAL_SETTINGS};
use embedded_graphics::{
    prelude::*,
    text::{Text, Alignment},
};
use crate::IOHandles;

pub enum StaticElement {
    Text(Point, FontSize, &'static LanguageString, ThemedColor, Alignment),
    Hostname(Point, FontSize, ThemedColor, Alignment),
    ServerStarter,
}

impl StaticElement {
    pub async fn draw(&self, h: &mut IOHandles<'_>) -> anyhow::Result<()> {
        match self {
            StaticElement::Text(p, fs, s, t, a) => {
                let lang = &PB_GLOBAL_SETTINGS.read().await.lang;
                let text = s[*lang];
                h.font.font.borrow_mut().set_size(*fs)?;
                h.font.fgcol = t.get().await;
                Text::with_alignment(text, *p, &h.font, *a).draw(&mut h.screen)?;
                Ok(())
            }
            StaticElement::Hostname(p, fs, t, a) => {
                let text = h.wifi.get_hostname();
                h.font.font.borrow_mut().set_size(*fs)?;
                h.font.fgcol = t.get().await;
                Text::with_alignment(text, *p, &h.font, *a).draw(&mut h.screen)?;
                Ok(())
            },
            StaticElement::ServerStarter => {
                h.wifi.open_ap().await?;
                h.http.start(h.into_config_change().await?).await?;
                Ok(())
            },
        }
    }
}
