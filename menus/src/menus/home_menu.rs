use crate::{MenuSignal, IOHandles, ComponentMenu, Menu};
use fontfile::FontSize;
use embedded_graphics::{
    prelude::*,
    text::{Text, Alignment},
    primitives::{PrimitiveStyle, PrimitiveStyleBuilder, Rectangle, Circle, Arc, Line},
    pixelcolor::Rgb565,
};
use embassy_futures::select::{Either5, select5};
use global_settings::{PB_GLOBAL_SETTINGS, Theme, rgb, rgb::RGB};
use pwm::{PwmNumber, Command, PwmAction, PwmPinState, PwmPinInfo};
use button_idf::{ButtonEventKind, ButtonType};
use rotenc::Direction;
use alloc::string::ToString;
use socket::{ ServerResponse, ServerResponseAction };
use alloc::vec::Vec;
use embassy_time::{Timer, Duration, Instant};

#[derive(Debug, Copy, Clone, PartialEq)]
enum HomeMenuMode {
    Browse,
    Edit
}

pub struct HomeMenu {
    mode: HomeMenuMode,
    selected_channel: PwmNumber,
    main_dial_undraw: Rectangle,
    pwm0_undraw: Rectangle,
    pwm1_undraw: Rectangle,
    pwm2_undraw: Rectangle,
    pwm3_undraw: Rectangle,
    timer_initial_deadline: Option<u64>,
}

const HID_TIMEOUT_STRING: &str = "⟴⟶";

fn encode_pin_state(p: PwmPinInfo) -> Vec<u8> {
    let mut buf = Vec::with_capacity(3);
    buf.push((p.duty >> 8) as u8);
    buf.push((p.duty & 0xff) as u8);
    buf.push(if p.state == PwmPinState::On { 0 } else { 1 });
    buf
}

impl HomeMenu {
    const CHANNEL_BOX: Rectangle = Rectangle::new(Point::new(0, 0), Size::new(40, 30));

    pub const fn new(t: Option<u64>) -> Self {
        HomeMenu {
            mode: HomeMenuMode::Browse,
            selected_channel: PwmNumber::Pwm0,
            main_dial_undraw: Rectangle::zero(),
            pwm0_undraw: Rectangle::zero(),
            pwm1_undraw: Rectangle::zero(),
            pwm2_undraw: Rectangle::zero(),
            pwm3_undraw: Rectangle::zero(),
            timer_initial_deadline: t,
        }
    }

    const fn undraw_style(theme: &Theme) -> PrimitiveStyle<Rgb565> {
        PrimitiveStyleBuilder::new()
            .fill_color(theme.bg().as_rgb565())
            .build()
    }

    const fn next_selection(&mut self) -> &mut Self {
        self.selected_channel = match self.selected_channel {
            PwmNumber::Pwm0 => PwmNumber::Pwm1,
            PwmNumber::Pwm1 => PwmNumber::Pwm0,
            PwmNumber::Pwm2 => PwmNumber::Pwm0,
            PwmNumber::Pwm3 => PwmNumber::Pwm0,
        };
        self
    }

    const fn channel_position(c: PwmNumber) -> Point {
        match c {
            PwmNumber::Pwm0 => Point::new(24, 130),
            PwmNumber::Pwm1 => Point::new(64, 130),
            PwmNumber::Pwm2 => Point::new(24, 100),
            PwmNumber::Pwm3 => Point::new(64, 100),
        }
    }

    async fn draw_main_dial(&mut self, selected: bool, theme: &Theme, h: &mut IOHandles<'_>) -> anyhow::Result<()> {
        h.font.font.borrow_mut().set_size(FontSize::Sz14)?;
        let current_state = self.selected_channel.get_state().await;
        let percentage = current_state.get_duty_pct();
        let percentage_string = percentage.to_string() + "%";
        self.main_dial_undraw.into_styled(Self::undraw_style(theme)).draw(&mut h.screen)?;
        let dial_end = (percentage as f32 * 2.7).deg();
        let dial = Arc::with_center(Point::new(64, 70), 80, 135.0.deg(), dial_end)
                    .into_styled(PrimitiveStyle::with_stroke(theme.fg().as_rgb565(), 5));
        h.font.fgcol = if selected { theme.highlight() } else { theme.fg() };
        let dial_text = Text::with_alignment(&percentage_string, Point::new(64, 78), &h.font, Alignment::Center);
        self.main_dial_undraw = dial.bounding_box(); // dial_text.bounding_box();
        dial.draw(&mut h.screen)?;
        dial_text.draw(&mut h.screen)?;
        let dial_colour = RGB::lerp(&rgb![255, 0, 0], &rgb![0, 255, 0], (percentage as f32) / 100.0).as_rgb565();
        Arc::with_center(Point::new(64, 70), 80, 135.0.deg(), dial_end)
                    .into_styled(PrimitiveStyle::with_stroke(dial_colour, 3))
                    .draw(&mut h.screen)?;
        h.font.fgcol = theme.fg();
        Ok(())
    }

    const fn channel_style(theme: &Theme, selected: bool) -> PrimitiveStyle<Rgb565> {
        PrimitiveStyleBuilder::new()
            .stroke_color(if selected { theme.highlight() } else { theme.fg() }.as_rgb565())
            .stroke_width(2)
            .build()
    }

    const fn power_indicator_style(theme: &Theme, state: PwmPinState) -> PrimitiveStyle<Rgb565> {
        PrimitiveStyleBuilder::new()
            .stroke_color(theme.fg().as_rgb565())
            .stroke_width(1)
            .fill_color(match state {
                PwmPinState::On => theme.highlight(),
                PwmPinState::Off => theme.bg(),
            }.as_rgb565())
            .build()
    }

    async fn draw_channel(&mut self, channel: PwmNumber, theme: &Theme, h: &mut IOHandles<'_>) -> anyhow::Result<()> {
        h.font.font.borrow_mut().set_size(FontSize::Sz7)?;
        let current_state = channel.get_state().await;
        let pos = Self::channel_position(channel);
        let surrounding_rect = Self::CHANNEL_BOX.translate(pos).into_styled(Self::channel_style(theme, self.selected_channel == channel)).draw(&mut h.screen)?;

        let percentage = current_state.get_duty_pct();
        let percentage_string = percentage.to_string() + "%";
        match channel {
            PwmNumber::Pwm0 => { self.pwm0_undraw }
            PwmNumber::Pwm1 => { self.pwm1_undraw }
            PwmNumber::Pwm2 => { self.pwm2_undraw }
            PwmNumber::Pwm3 => { self.pwm3_undraw }
        }.into_styled(Self::undraw_style(theme)).draw(&mut h.screen)?;
        let channel_text = Text::with_alignment(&percentage_string, pos + Point::new(20, 10), &h.font, Alignment::Center);
        match channel {
            PwmNumber::Pwm0 => { self.pwm0_undraw = channel_text.bounding_box(); }
            PwmNumber::Pwm1 => { self.pwm1_undraw = channel_text.bounding_box(); }
            PwmNumber::Pwm2 => { self.pwm2_undraw = channel_text.bounding_box(); }
            PwmNumber::Pwm3 => { self.pwm3_undraw = channel_text.bounding_box(); }
        };
        channel_text.draw(&mut h.screen)?;

        Circle::new(pos + Point::new(15, 15), 10).into_styled(Self::power_indicator_style(theme, current_state.state)).draw(&mut h.screen)?;
        Ok(())
    }

    fn draw_hid_block_indicator(h: &mut IOHandles<'_>) -> anyhow::Result<()> {
        h.font.font.borrow_mut().set_size(FontSize::Sz12)?;
        let bt = Text::with_alignment(
            HID_TIMEOUT_STRING,
            Point::new(100, 15),
            &h.font,
            Alignment::Right);
        bt.draw(&mut h.screen)?;
        Ok(())
    }

    pub(crate) async fn run(&mut self, h: &mut IOHandles<'_>) -> anyhow::Result<MenuSignal> {
        let theme = PB_GLOBAL_SETTINGS.read().await.theme;
        h.screen.clear(theme.bg().as_rgb565())?;
        h.font.fgcol = theme.fg();
        h.font.bgcol = theme.bg();
        h.font.font.borrow_mut().set_size(FontSize::Sz14)?;
        let mut hid_deadline = self.timer_initial_deadline;
        if let Some(_) = hid_deadline {
            Self::draw_hid_block_indicator(h)?;
        }

        Text::with_alignment("⚙", Point::new(123, 155), &h.font, Alignment::Right).draw(&mut h.screen)?;
        h.font.font.borrow_mut().set_size(FontSize::Sz12)?;
        Text::with_alignment("⏻", Point::new(5, 150), &h.font, Alignment::Left).draw(&mut h.screen)?;
        Text::with_alignment(
            // if h.wifi.is_connected() { "" } else { "" },
            "",
            Point::new(123, 15),
            &h.font,
            Alignment::Right)
            .draw(&mut h.screen)?;
        // TODO: fix the no-wifi symbol
        if !h.wifi.is_connected() {
            let fg = theme.fg();
            let bg = theme.bg();
            Line::new(Point::new(123, 15), Point::new(123-12, 15-12))
                .into_styled(PrimitiveStyle::with_stroke(theme.fg().as_rgb565(), 2))
                .draw(&mut h.screen)?;
            Line::new(Point::new(125, 15), Point::new(125-12, 15-12))
                .into_styled(PrimitiveStyle::with_stroke(theme.bg().as_rgb565(), 2))
                .draw(&mut h.screen)?;
        }

        let hid_blocking_text = Text::with_alignment(
            HID_TIMEOUT_STRING,
            Point::new(100, 15),
            &h.font,
            Alignment::Right);
        let hid_blocking_undraw_box = hid_blocking_text.bounding_box();

        self.draw_main_dial(false, &theme, h).await?;
        self.draw_channel(PwmNumber::Pwm1, &theme, h).await?;
        self.draw_channel(PwmNumber::Pwm0, &theme, h).await?;

        // let ip = h.wifi.wget("http://ifconfig.me").await.unwrap();
        // log::error!("my ip! {}", ip);

        h.pwm_output.send_await(Command::new(PwmAction::EnablePwm, 0)).await;
        h.server.enable_receive_packets();

        loop {
            let result = select5(
                h.rotenc.receive(0),
                h.button.receive(),
                h.pwm_output.wait_result(),
                h.server.receive(),
                async {
                    log::info!("timer time: {:?}", hid_deadline.map(|k| k - u64::min(Instant::now().as_ticks(), k)));
                    if let Some(t) = hid_deadline {
                        Timer::at(Instant::from_ticks(t)).await;
                    } else {
                        core::future::pending::<()>().await;
                    }
                }
            ).await;
            match (result, self.mode, hid_deadline) {
                (Either5::First(r), HomeMenuMode::Browse, _) => {
                    self.next_selection();
                    self.draw_main_dial(false, &theme, h).await?;
                    self.draw_channel(PwmNumber::Pwm1, &theme, h).await?;
                    self.draw_channel(PwmNumber::Pwm0, &theme, h).await?;
                },
                (Either5::Second(b), _, hid_deadline) => {
                    match (&b.button_type, &b.event, hid_deadline) {
                        (ButtonType::Right, ButtonEventKind::Down, _) => {
                            // transition to settings menu
                            // todo!("transition to settings menu")
                            h.pwm_output.send_await(Command::new(PwmAction::DisablePwm, 0)).await;
                            h.server.disable_receive_packets();
                            return Ok(MenuSignal::TransitionAndSetSelfTimeout(Menu::ComponentMenu(ComponentMenu::Settings), hid_deadline));
                        },
                        (ButtonType::Left, ButtonEventKind::Down, None) => {
                            h.pwm_output.send_await(Command::new(
                                PwmAction::Toggle(self.selected_channel), 
                                0 
                            )).await;
                            let state = self.selected_channel.get_state().await;
                            self.draw_channel(self.selected_channel, &theme, h).await?;
                        },
                        (ButtonType::Rotenc, ButtonEventKind::Down, None) => {
                            self.mode = match self.mode {
                                HomeMenuMode::Edit => HomeMenuMode::Browse,
                                HomeMenuMode::Browse => HomeMenuMode::Edit,
                            };
                            self.draw_main_dial(self.mode == HomeMenuMode::Edit, &theme, h).await?;
                        },
                        _ => ()
                    }
                },
                (Either5::First(r), HomeMenuMode::Edit, None) => {
                    // control PWM values
                    let state = self.selected_channel.get_state().await;
                    if r > 0 {
                        // let new_duty = if state.duty >= (99 * 163) {
                        //     16383
                        // } else {
                        //     state.duty.saturating_add(163)
                        // };
                        h.pwm_output.send_and_forget(Command::new(
                            // PwmAction::SetDuty(self.selected_channel, new_duty), 
                            PwmAction::IncDutyPct(self.selected_channel, r.min(255) as u8),
                            0 
                        )).await;
                    } else {
                        // let new_duty = if state.duty == 16383 {
                        //     99 * 163
                        // } else {
                        //     state.duty.saturating_sub(163)
                        // };
                        h.pwm_output.send_and_forget(Command::new(
                            // PwmAction::SetDuty(self.selected_channel, new_duty), 
                            PwmAction::DecDutyPct(self.selected_channel, (-r).min(255) as u8),
                            0 
                        )).await;
                    }
                },
                (Either5::First(r), HomeMenuMode::Edit, Some(_)) => { },
                (Either5::Third(_), mode, _) => {
                    self.draw_main_dial(mode == HomeMenuMode::Edit, &theme, h).await?;
                    self.draw_channel(PwmNumber::Pwm1, &theme, h).await?;
                    self.draw_channel(PwmNumber::Pwm0, &theme, h).await?;
                }
                (Either5::Fourth(cmd), _, _) => {
                    let unwrapped_cmd = cmd?;
                    let action = unwrapped_cmd.action;
                    let time = unwrapped_cmd.time as u64 * 10;
                    match action {
                        ServerResponseAction::BlockHid(time) => {
                            let millis = time as u64 * 10;
                            let instant_deadline = Instant::now() + Duration::from_millis(millis);
                            hid_deadline = Some(instant_deadline.as_ticks());
                            Self::draw_hid_block_indicator(h)?;
                        },
                        ServerResponseAction::BlockHidRelative(time) => {
                            let millis = time as u64 * 10;
                            todo!("block HID for relative amount of time");
                        },
                        ServerResponseAction::ToggleChannel(c) => {
                            h.pwm_output.send_and_forget(Command::new(
                                PwmAction::Toggle(c), time
                            )).await;
                        },
                        ServerResponseAction::ChannelOff(c) => {
                            h.pwm_output.send_and_forget(Command::new(
                                PwmAction::Off(c), time
                            )).await;
                        },
                        ServerResponseAction::ChannelOn(c) => {
                            h.pwm_output.send_and_forget(Command::new(
                                PwmAction::On(c), time
                            )).await;
                        },
                        ServerResponseAction::SetPwmValue(val, c) => {
                            h.pwm_output.send_and_forget(Command::new(
                                PwmAction::SetDuty(c, val), time
                            )).await;
                        },
                        ServerResponseAction::SetPwmValueRelative(val, c) => {
                            h.pwm_output.send_and_forget(Command::new(
                                PwmAction::SetDutyRelative(c, val), time
                            )).await;
                        },
                        ServerResponseAction::GetState(c) => {
                            let pin_info = c.get_state().await;
                            let encoded = encode_pin_state(pin_info);
                            log::error!("sending pin state: {:?}", encoded);
                            h.server.send(encoded).await?;
                        },
                        ServerResponseAction::None => {},
                    };
                    self.draw_main_dial(self.mode == HomeMenuMode::Edit, &theme, h).await?;
                    self.draw_channel(PwmNumber::Pwm1, &theme, h).await?;
                    self.draw_channel(PwmNumber::Pwm0, &theme, h).await?;
                },
                (Either5::Fifth(_), _, _) => {
                    hid_deadline = None;
                    hid_blocking_undraw_box.into_styled(Self::undraw_style(&theme)).draw(&mut h.screen)?;
                },
            }
            // let text = Text::with_alignment("menu", Point::new(10, 20), &h.font, Alignment::Left);
            // text.draw(&mut h.screen)?;
        }
    }
}
