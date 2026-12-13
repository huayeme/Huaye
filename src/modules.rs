pub mod dashboard;
pub mod settings;
pub mod terminal;

pub fn build_app_modules() -> Vec<Box<dyn crate::core::module::AppModule>> {
    let (home, terminal) = dashboard::SerialView::pair(terminal::Terminal::new());
    vec![
        Box::new(home),
        Box::new(settings::SettingsModule::new()),
        Box::new(terminal),
    ]
}
