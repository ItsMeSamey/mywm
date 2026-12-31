use crate::MyWm;
use smithay::{
    backend::renderer::{
        element::{
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            Kind,
        },
        gles::{GlesRenderer, GlesTarget},
        ExportMem, Renderer, TextureMapping,
    },
    output::Output,
    utils::{Physical, Rectangle, Size, Transform},
};
#[derive(PartialEq)]
struct PanelKey {
    sharing: bool,
    muted: Option<bool>,
    mic_muted:Option<bool>,
    audio_hover:Option<mywm::ui::Control>,
    radios: [(bool, String); 2],
    raster: u32,
    selected: usize,
    status: String,
    values: [Option<u8>; 3],
    players: (usize, usize),
    media: Option<(String, String, String, bool, i64, i64, u64)>,
}
// The cached key owns its strings; incoming frame state only borrows them.
#[derive(Clone, Copy, PartialEq)]
struct PanelKeyRef<'a> {
    sharing: bool,
    muted: Option<bool>,
    mic_muted:Option<bool>,
    audio_hover:Option<mywm::ui::Control>,
    radios: [(bool, &'a str); 2],
    raster: u32,
    selected: usize,
    status: &'a str,
    values: [Option<u8>; 3],
    players: (usize, usize),
    media: Option<(&'a str, &'a str, &'a str, bool, i64, i64, u64)>,
}
impl PanelKey {
    fn borrowed(&self) -> PanelKeyRef<'_> {
        PanelKeyRef {
            sharing: self.sharing,
            muted: self.muted,
            mic_muted:self.mic_muted,
            audio_hover:self.audio_hover,
            radios: self.radios.each_ref().map(|(on, label)| (*on, label.as_str())),
            raster: self.raster,
            selected: self.selected,
            status: self.status.as_str(),
            values: self.values,
            players: self.players,
            media: self.media.as_ref().map(|(bus, title, artist, playing, position, duration, artwork_key)| {
                (bus.as_str(), title.as_str(), artist.as_str(), *playing, *position, *duration, *artwork_key)
            }),
        }
    }
}
impl PanelKeyRef<'_> {
    fn changed_slider(self, old: PanelKeyRef<'_>) -> Option<usize> {
        if self.audio_hover.is_some() || (Self { values: old.values, ..self }) != old {
            return None;
        }
        let mut changed = (0..3).filter(|&i| self.values[i] != old.values[i]);
        let i = changed.next()?;
        changed.next().is_none().then_some(i)
    }

    fn owned(self) -> PanelKey {
        PanelKey {
            sharing: self.sharing,
            muted: self.muted,
            mic_muted:self.mic_muted,
            audio_hover:self.audio_hover,
            radios: self.radios.map(|(on, label)| (on, label.to_owned())),
            raster: self.raster,
            selected: self.selected,
            status: self.status.to_owned(),
            values: self.values,
            players: self.players,
            media: self.media.map(|(bus, title, artist, playing, position, duration, artwork_key)| {
                (bus.to_owned(), title.to_owned(), artist.to_owned(), playing, position, duration, artwork_key)
            }),
        }
    }
}
type LauncherKey = (String, usize, u32, usize, usize, usize);
type LauncherCells = std::rc::Rc<[MemoryRenderBuffer]>;
fn launcher_matches(
    old: &LauncherKey, query: &str, selected: usize, raster: u32,
    cols: usize, rows: usize, revision: usize,
) -> bool {
    (old.0.as_str(), old.1, old.2, old.3, old.4, old.5) ==
        (query, selected, raster, cols, rows, revision)
}
// Selection does not affect the query, result count or loading state.
// Catalog and loading transitions advance the revision. On a selection
// change keep the search texture and stop matching at the page boundary.
fn launcher_page<T, B: Clone>(
    key: &LauncherKey, previous: Option<(&LauncherKey, &[B])>,
    matches: impl Iterator<Item = T>, search: impl FnOnce(usize) -> B,
    mut cell: impl FnMut(T, bool) -> B,
) -> Vec<B> {
    let (query, selected, raster, cols, rows, revision) = key;
    let page = cols * rows;
    let offset = selected / page * page;
    let reusable = previous.filter(|(old, buffers)| {
        !buffers.is_empty() && launcher_matches(old, query, old.1, *raster, *cols, *rows, *revision)
    });
    let mut matches = matches.enumerate();
    let mut cells = Vec::new();
    if let Some((_, buffers)) = reusable {
        cells.push(buffers[0].clone());
    }
    let mut count = 0;
    for (i, item) in matches.by_ref().take(offset.saturating_add(page)) {
        count = i + 1;
        if i < offset { continue; }
        if let Some((old, buffers)) = reusable {
            if old.1 / page == selected / page && i != old.1 && i != *selected {
                if let Some(buffer) = buffers.get(cells.len()) {
                    cells.push(buffer.clone());
                    continue;
                }
            }
        }
        cells.push(cell(item, i == *selected));
    }
    if reusable.is_none() {
        cells.insert(0, search(count + matches.count()));
    }
    cells
}

#[test]
fn launcher_selection_reuses_header_and_only_redraws_changed_cells() {
    let key = ("q".to_owned(), 0, 2, 2, 2, 7);
    let draw = |i: usize, selected: bool| (i, selected);
    let header = |n| (n, false);
    let first = launcher_page(&key, None, 0..7, header, draw);
    assert_eq!(first, [(7,false),(0,true),(1,false),(2,false),(3,false)]);
    let mut next = key.clone();
    next.1 = 2;
    let mut draws = 0;
    let same = launcher_page(&next, Some((&key, &first)),
        (0..7).inspect(|i| assert!(*i < 4)), |_| panic!("rerendered header"),
        |i, selected| { draws += 1; draw(i, selected) });
    assert_eq!(draws, 2);
    assert_eq!(same, launcher_page(&next, None, 0..7, header, draw));
    next.1 = 5;
    let last = launcher_page(&next, Some((&key, &first)), 0..7, |_| panic!("rerendered header"), draw);
    assert_eq!(last, [(7,false),(4,false),(5,true),(6,false)]);
    next.5 += 1;
    assert_eq!(launcher_page(&next, Some((&key, &first)), 0..0, header, draw), [(0,false)]);
}

#[cfg(test)]
pub(crate) mod cache_tests {
    use super::*;
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
        hint::black_box,
    };

    // The test allocator is process-wide, but observation is thread-local.
    // Const, no-drop TLS means tracking itself cannot allocate or recurse.
    thread_local! {
        static COUNTS: Cell<Option<[usize; 3]>> = const { Cell::new(None) };
    }
    struct CountingSystem;
    fn record(index: usize) {
        let _ = COUNTS.try_with(|counts| {
            if let Some(mut values) = counts.get() {
                values[index] += 1;
                counts.set(Some(values));
            }
        });
    }
    unsafe impl GlobalAlloc for CountingSystem {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            record(0);
            unsafe { System.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            record(0);
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            record(1);
            unsafe { System.realloc(ptr, layout, new_size) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            record(2);
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: CountingSystem = CountingSystem;

    pub(crate) fn count_allocations(f: impl FnOnce()) -> [usize; 3] {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                COUNTS.with(|counts| counts.set(None));
            }
        }
        COUNTS.with(|counts| {
            assert!(counts.get().is_none());
            counts.set(Some([0; 3]));
        });
        let reset = Reset;
        f();
        let result = COUNTS.with(|counts| counts.get().unwrap());
        drop(reset);
        result
    }

    #[test]
    fn drawer_and_lock_header_cache_hits_allocate_nothing(){
        let names=vec!["Browser".to_owned(),"Player".to_owned()];
        let key=ClockRegionKey{time:crate::panel::clock_text(),raster:1,workspace:0,page:0};
        let warm=cached_region(1,1,key,|old,new|matches!(old,CachedRegionKey::Clock(k) if k==new),|k|(CachedRegionKey::Clock(k),tiny_skia::Pixmap::new(2,2).unwrap()));
        let hit=count_allocations(||{for _ in 0..100{
            assert!(name_set_matches(&names,|visit|{visit("Player");visit("Browser");visit("Player");}));
            assert!(!name_set_matches(&names,|visit|visit("Browser")));
            let r=cached_region(1,1,key,|old,new|matches!(old,CachedRegionKey::Clock(k) if k==new),|_|panic!("clock cache missed"));drop(r);
            let slots=[Some(warm.clone()),None,Some(warm.clone()),None,None];for b in slots.into_iter().flatten(){drop(b);}
            let mut regions=smallvec::SmallVec::<[i32;8]>::new();regions.push(1);regions.push(2);drop(black_box(regions));
        }});assert_eq!(hit,[0,0,0],"{hit:?}");
        let next=ClockRegionKey{workspace:5,..key};
        let mut rebuilt=false;
        drop(cached_region(1,1,next,|old,new|matches!(old,CachedRegionKey::Clock(k) if k==new),|k|{
            rebuilt=true;(CachedRegionKey::Clock(k),tiny_skia::Pixmap::new(2,2).unwrap())
        }));
        assert!(rebuilt,"bank switch must invalidate the cached header");
        rebuilt=false;
        drop(cached_region(1,1,ClockRegionKey{page:1,..next},|old,new|matches!(old,CachedRegionKey::Clock(k) if k==new),|k|{
            rebuilt=true;(CachedRegionKey::Clock(k),tiny_skia::Pixmap::new(2,2).unwrap())
        }));
        assert!(rebuilt,"workspace page must invalidate the cached header");
        REGIONS.with(|c|c.borrow_mut()[1]=None);
    }
    #[test]
    fn panel_cache_hit_never_allocates_and_preserves_equality() {
        let incoming = PanelKeyRef {
            sharing: true,
            muted: Some(false),
            mic_muted:Some(false),audio_hover:None,
            radios: [(true, "Network"), (false, "Updating…")],
            raster: 2,
            selected: 3,
            status: "87% charging",
            values: [Some(10), None, Some(30)],
            players: (1, 2),
            media: Some(("bus", "Title", "Artist", true, 10, 100, 42)),
        };
        let key = incoming.owned();
        let misses = [
            PanelKeyRef { sharing: false, ..incoming },
            PanelKeyRef { muted: Some(true), ..incoming },
            PanelKeyRef { muted:None, ..incoming },
            PanelKeyRef { mic_muted:Some(true), ..incoming },
            PanelKeyRef { mic_muted:None, ..incoming },
            PanelKeyRef { audio_hover:Some(mywm::ui::Control::Microphone), ..incoming },
            PanelKeyRef { radios: [(false, "Network"), (false, "Updating…")], ..incoming },
            PanelKeyRef { radios: [(true, "Other"), (false, "Updating…")], ..incoming },
            PanelKeyRef { radios: [(true, "Network"), (true, "Updating…")], ..incoming },
            PanelKeyRef { radios: [(true, "Network"), (false, "Other")], ..incoming },
            PanelKeyRef { raster: 3, ..incoming },
            PanelKeyRef { selected: 4, ..incoming },
            PanelKeyRef { status: "86% charging", ..incoming },
            PanelKeyRef { values: [Some(10), Some(20), Some(30)], ..incoming },
            PanelKeyRef { players: (0, 2), ..incoming },
            PanelKeyRef { players: (1, 3), ..incoming },
            PanelKeyRef { media: None, ..incoming },
            PanelKeyRef { media: Some(("other", "Title", "Artist", true, 10, 100, 42)), ..incoming },
            PanelKeyRef { media: Some(("bus", "Other", "Artist", true, 10, 100, 42)), ..incoming },
            PanelKeyRef { media: Some(("bus", "Title", "Other", true, 10, 100, 42)), ..incoming },
            PanelKeyRef { media: Some(("bus", "Title", "Artist", false, 10, 100, 42)), ..incoming },
            PanelKeyRef { media: Some(("bus", "Title", "Artist", true, 11, 100, 42)), ..incoming },
            PanelKeyRef { media: Some(("bus", "Title", "Artist", true, 10, 101, 42)), ..incoming },
            PanelKeyRef { media: Some(("bus", "Title", "Artist", true, 10, 100, 43)), ..incoming },
        ];
        let hit = count_allocations(|| {
            for _ in 0..100 {
                assert!(black_box(&key).borrowed() == black_box(incoming));
                for miss in misses {
                    assert!(black_box(&key).borrowed() != black_box(miss));
                }
            }
        });
        assert_eq!(hit, [0; 3]);
        // Prior hot path created an owned key on every hit; this is the
        // conservative cost of its six nonempty strings (excluding its extra
        // copy of status).
        let previous = count_allocations(|| drop(black_box(incoming.owned())));
        assert!(previous[0] >= 6 && previous[2] >= 6, "{previous:?}");
        eprintln!("panel cache key hit alloc/realloc/free={hit:?}, old owned key={previous:?}");
    }

    #[test]
    fn history_region_hit_is_allocation_free_and_tracks_finished_previews() {
        let meta=HistoryMeta{notifications:true,expanded:true,raster:1,height:20,width:30,offset:0,top:0,total:20,revision:4};
        let rows=vec![(1,"title".into(),"body".into(),false),(2,"other".into(),"body2".into(),false)];
        let failed=Preview::default();
        assert!(failed.set(None).is_ok());
        let ready=Preview::default();
        assert!(ready.set(Some(tiny_skia::Pixmap::new(1,1).unwrap())).is_ok());
        let probe=|id| Some(if id==1 {failed.clone()} else {ready.clone()});
        let draw=|_:&[(String,String)],icons:&[Option<Preview>]|{
            assert!(icons[0].as_ref().unwrap().get().unwrap().is_none());
            assert!(icons[1].as_ref().unwrap().get().unwrap().is_some());
            tiny_skia::Pixmap::new(1,1).unwrap()
        };
        REGIONS.with(|c|c.borrow_mut()[3]=None);
        history_region(3,meta,"filter",&rows,probe,draw);
        let hit=count_allocations(||for _ in 0..100 {
            drop(black_box(history_region(3,meta,"filter",&rows,probe,|_,_|panic!("redraw on hit"))));
        });
        assert_eq!(hit,[0;3]);
        REGIONS.with(|c|{
            let mut slots=c.borrow_mut();
            if let Some((CachedRegionKey::History(k),_))=&mut slots[3] {k.ready.fill(false)}
        });
        history_region(3,meta,"filter",&rows,probe,draw);
        assert!(REGIONS.with(|c| matches!(&c.borrow()[3],Some((CachedRegionKey::History(k),_)) if k.ready==[true,true])));
        REGIONS.with(|c|c.borrow_mut()[3]=None);
    }

    #[test]
    fn clipboard_region_cache_hit_never_allocates() {
        let key=ClipboardRegionKey{generation:123,image_present:false,raster:1,height:90};
        let pix=||tiny_skia::Pixmap::new(1,1).unwrap();
        drop(clipboard_region(key,pix));
        let hit=count_allocations(||for _ in 0..100 {
            drop(black_box(clipboard_region(black_box(key),||panic!("redraw on hit"))));
        });
        assert_eq!(hit,[0;3]);
        let old=count_allocations(||drop(black_box((vec![(black_box(key.generation).to_string(),String::new())],key.image_present,key.raster,key.height))));
        assert!(old[0]>=2 && old[2]>=2,"{old:?}");
        for miss in [ClipboardRegionKey{generation:124,..key},ClipboardRegionKey{image_present:true,..key},ClipboardRegionKey{raster:2,..key},ClipboardRegionKey{height:91,..key}] {
            drop(clipboard_region(key,pix));let mut draws=0;
            drop(clipboard_region(miss,||{draws+=1;pix()}));assert_eq!(draws,1);
            drop(clipboard_region(miss,||panic!("redraw on updated hit")));
        }
        REGIONS.with(|c|c.borrow_mut()[4]=None);
        eprintln!("clipboard cache hit={hit:?}; previous={old:?}");
    }

    #[test]
    fn launcher_cache_hit_keeps_shared_cells_without_allocating() {
        let key = ("Launch terminal".to_owned(), 1, 2, 3, 4, 5);
        let cells: LauncherCells = vec![MemoryRenderBuffer::from_slice(
            &[0, 0, 0, 255],
            smithay::backend::allocator::Fourcc::Abgr8888,
            (1, 1),
            1,
            Transform::Normal,
            None,
        )]
        .into();
        let hit = count_allocations(|| {
            for _ in 0..100 {
                assert!(launcher_matches(black_box(&key), "Launch terminal", 1, 2, 3, 4, 5));
                let same = black_box(cells.clone());
                assert!(std::rc::Rc::ptr_eq(&same, &cells));
            }
        });
        assert_eq!(hit, [0; 3]);
        assert!(!launcher_matches(&key, "Other", 1, 2, 3, 4, 5));
        assert!(!launcher_matches(&key, "Launch terminal", 0, 2, 3, 4, 5));
        assert!(!launcher_matches(&key, "Launch terminal", 1, 0, 3, 4, 5));
        assert!(!launcher_matches(&key, "Launch terminal", 1, 2, 0, 4, 5));
        assert!(!launcher_matches(&key, "Launch terminal", 1, 2, 3, 0, 5));
        assert!(!launcher_matches(&key, "Launch terminal", 1, 2, 3, 4, 0));
        let previous = count_allocations(|| {
            // Previously the key and the cached Vec were both cloned.
            let old = black_box(key.clone());
            let old_cells = black_box(cells.to_vec());
            drop((old, old_cells));
        });
        assert!(previous[0] >= 2 && previous[2] >= 2, "{previous:?}");
        eprintln!("launcher cache key/cells hit alloc/realloc/free={hit:?}, previous={previous:?}");
    }
}

thread_local! {
 static OSD_CACHE:std::cell::RefCell<Option<((mywm::ui::Control,u8,u32,bool),MemoryRenderBuffer)>>=const{std::cell::RefCell::new(None)};
 static LAUNCHER_CACHE:std::cell::RefCell<Option<(LauncherKey,LauncherCells)>>=const{std::cell::RefCell::new(None)};
 static LOCK_CACHE:std::cell::RefCell<Option<(LockKey,MemoryRenderBuffer)>>=const{std::cell::RefCell::new(None)};
 static SETTINGS_CACHE:std::cell::RefCell<Option<((Vec<String>,usize,u32,u32),MemoryRenderBuffer)>>=const{std::cell::RefCell::new(None)};
 static NOTICE:std::cell::RefCell<Option<(String,u32,MemoryRenderBuffer)>>=const{std::cell::RefCell::new(None)};
 static THEME_SOLIDS:std::cell::RefCell<[Option<([u8;4],MemoryRenderBuffer)>;3]>=Default::default();
 static PANEL_CACHE:std::cell::RefCell<Option<(PanelKey,MemoryRenderBuffer)>>=const{std::cell::RefCell::new(None)};
}
type MenuKey = (String, Vec<String>, usize, u32, u64, u16);
thread_local! {
 static SUBMENU:std::cell::RefCell<Option<(MenuKey,MemoryRenderBuffer)>>=const{std::cell::RefCell::new(None)};
}
/// Palette-dependent raster textures are invalidated once per actual
/// appearance change; decoded client thumbnails/cursors remain intact.
pub(crate) fn invalidate_theme(){
    retire_ui_rasters();
}

// These are exclusively compositor-owned raster buffers. Keep cursor and
// decoded/client caches outside this boundary. A hidden UI is rebuilt on
// demand; report ownership retirement so the existing GL cleanup path runs.
pub(crate) fn retire_ui_rasters()->bool{
    let mut retired=retire_osd_raster();
    retired|=LAUNCHER_CACHE.with(|c|c.borrow_mut().take().is_some());
    retired|=LOCK_CACHE.with(|c|c.borrow_mut().take().is_some());
    retired|=SETTINGS_CACHE.with(|c|c.borrow_mut().take().is_some());
    retired|=PANEL_CACHE.with(|c|c.borrow_mut().take().is_some());
    retired|=SUBMENU.with(|c|c.borrow_mut().take().is_some());
    ACTIVE_NOTICE_RETRY.with(|r|r.set(false));
    retired|=ACTIVE_NOTICES.with(|c|c.borrow_mut().take().is_some());
    retired|=NOTICE.with(|c|c.borrow_mut().take().is_some());
    REGIONS.with(|c|for slot in c.borrow_mut().iter_mut(){retired|=slot.take().is_some();});
    THEME_SOLIDS.with(|c|for slot in c.borrow_mut().iter_mut(){retired|=slot.take().is_some();});
    // Expired decoded source pixmaps are CPU-only, not another GL cleanup
    // obligation. Keep bounded live-source previews for cheap reopen.
    prune_expired_previews();
    retired
}
fn retire_osd_raster()->bool{OSD_CACHE.with(|c|c.borrow_mut().take().is_some())}
// One shared presentation gate for the actual raster and both native wake
// paths. The current screenshot or frozen selection owns the replacement UI;
// the old cosmetic mark must not keep a 16ms scheduler obligation alive.
pub(crate) fn capture_flash_visible_flags(output_active:bool, locked:bool, selecting:bool,
    frozen:bool, screenshot:bool)->bool {
    output_active&&!locked&&!selecting&&!frozen&&!screenshot
}
fn capture_flash_visible(state:&MyWm)->bool {
    capture_flash_visible_flags(state.visibility.is_output_active(),state.locked,state.selecting,
        state.frozen.is_some(),state.screenshot)
}
pub(crate) fn capture_flash_wake(state:&MyWm)->bool {
    state.capture_flash.is_some()&&capture_flash_visible(state)
}
fn capture_flash_progress(flash:&mut Option<std::time::Instant>,visible:bool,now:std::time::Instant)->Option<f32>{
    if !visible { *flash=None;return None; }
    let t=now.saturating_duration_since((*flash)?).as_secs_f32()/0.16;
    if t>=1. { *flash=None;None } else { Some(t) }
}
#[test]
fn hidden_capture_flash_retires_without_reappearing_and_visible_flash_expires(){
    use std::time::{Duration,Instant};
    let at=Instant::now();
    for (active,locked,selecting,frozen,screenshot) in [
        (false,false,false,false,false),(true,true,false,false,false),
        (true,false,true,false,false),(true,false,false,true,false),(true,false,false,false,true)
    ] {
        let mut flash=Some(at);
        let visible=capture_flash_visible_flags(active,locked,selecting,frozen,screenshot);
        assert!(!visible);
        assert_eq!(capture_flash_progress(&mut flash,visible,at+Duration::from_millis(10)),None);
        assert_eq!(flash,None);
        assert_eq!(capture_flash_progress(&mut flash,true,at+Duration::from_millis(20)),None);
    }
    let visible=capture_flash_visible_flags(true,false,false,false,false);
    assert!(visible);
    let mut flash=Some(at);
    assert_eq!(capture_flash_progress(&mut flash,visible,at),Some(0.));
    assert!((capture_flash_progress(&mut flash,visible,at+Duration::from_millis(80)).unwrap()-0.5).abs()<0.001);
    assert_eq!(capture_flash_progress(&mut flash,visible,at+Duration::from_millis(160)),None);
    assert_eq!(flash,None);
    // A later real capture submission is a fresh independent owner.
    flash=Some(at+Duration::from_secs(1));
    assert_eq!(capture_flash_progress(&mut flash,visible,at+Duration::from_secs(1)),Some(0.));
}
pub(crate) fn cancel_osd(state:&mut MyWm){
    state.osd=None;
    state.retired_buffers|=retire_osd_raster();
}
fn with_theme_solid(index:usize,color:[u8;4],f:impl FnOnce(&MemoryRenderBuffer)){
    THEME_SOLIDS.with(|cache|{
        let mut cache=cache.borrow_mut();
        let slot=&mut cache[index];
        if slot.as_ref().is_none_or(|(old,_)|*old!=color){
            let alpha=u16::from(color[3]);let mut pixel=color;
            for v in &mut pixel[..3]{*v=((u16::from(*v)*alpha+127)/255)as u8;}
            *slot=Some((color,MemoryRenderBuffer::from_slice(&pixel,
                smithay::backend::allocator::Fourcc::Abgr8888,(1,1),1,Transform::Normal,None)));
        }
        f(&slot.as_ref().unwrap().1);
    })
}
#[test]
fn hidden_ui_rasters_retire_once_and_rebuild_on_show(){
    retire_ui_rasters();
    let buffer=||pixels(tiny_skia::Pixmap::new(2,2).unwrap(),1);
    let key=ClockRegionKey{time:crate::panel::clock_text(),raster:1,workspace:0,page:0};
    let mut built=0;
    let mut show=||drop(cached_region(1,1,key,|old,new|matches!(old,CachedRegionKey::Clock(k) if k==new),|k|{
        built+=1;(CachedRegionKey::Clock(k),tiny_skia::Pixmap::new(2,2).unwrap())
    }));
    show();show();drop(show);assert_eq!(built,1);
    OSD_CACHE.with(|c|*c.borrow_mut()=Some(((mywm::ui::Control::Volume,50,1,false),buffer())));
    SETTINGS_CACHE.with(|c|*c.borrow_mut()=Some(((vec![],0,1,20),buffer())));
    SUBMENU.with(|c|*c.borrow_mut()=Some(((String::new(),vec![],0,1,0,0),buffer())));
    NOTICE.with(|c|*c.borrow_mut()=Some((String::new(),1,buffer())));
    LOCK_CACHE.with(|c|*c.borrow_mut()=Some((LockKey{time:key.time,count:0,pending:false,failed:false,raster:1,senders:vec![],players:vec![]},buffer())));
    LAUNCHER_CACHE.with(|c|*c.borrow_mut()=Some(((String::new(),0,1,1,1,0),vec![buffer()].into())));
    PANEL_CACHE.with(|c|*c.borrow_mut()=Some((PanelKeyRef{
        sharing:false,muted:None,mic_muted:None,audio_hover:None,radios:[(false,""),(false,"")],raster:1,selected:0,status:"",
        values:[None;3],players:(0,0),media:None
    }.owned(),buffer())));
    ACTIVE_NOTICES.with(|c|*c.borrow_mut()=Some(ActiveNotices{key:(0,1,1,mywm::policy::Theme::Dark),
        cards:vec![NoticeCard{title:String::new(),body:String::new(),image:None,ready:true,buffer:buffer()}]}));
    with_theme_solid(0,[1,2,3,255],|_|{});
    // Cancelling the OSD leaves the unrelated drawer cache warm.
    assert!(retire_osd_raster());assert!(!retire_osd_raster());
    REGIONS.with(|c|assert!(c.borrow()[1].is_some()));
    // Lock and successful screen-off share this exact retirement helper.
    assert!(retire_ui_rasters());assert!(!retire_ui_rasters());
    OSD_CACHE.with(|c|assert!(c.borrow().is_none()));
    SETTINGS_CACHE.with(|c|assert!(c.borrow().is_none()));
    SUBMENU.with(|c|assert!(c.borrow().is_none()));
    NOTICE.with(|c|assert!(c.borrow().is_none()));
    LOCK_CACHE.with(|c|assert!(c.borrow().is_none()));
    LAUNCHER_CACHE.with(|c|assert!(c.borrow().is_none()));
    PANEL_CACHE.with(|c|assert!(c.borrow().is_none()));
    ACTIVE_NOTICES.with(|c|assert!(c.borrow().is_none()));
    REGIONS.with(|c|assert!(c.borrow().iter().all(Option::is_none)));
    THEME_SOLIDS.with(|c|assert!(c.borrow().iter().all(Option::is_none)));
    assert!(cache_tests::count_allocations(||{assert!(!retire_ui_rasters());})==[0,0,0]);
    let mut rebuilt=false;
    drop(cached_region(1,1,key,|old,new|matches!(old,CachedRegionKey::Clock(k) if k==new),|k|{
        rebuilt=true;(CachedRegionKey::Clock(k),tiny_skia::Pixmap::new(2,2).unwrap())
    }));
    assert!(rebuilt);assert!(retire_ui_rasters());
}

#[test]
fn themed_solid_cache_hits_are_allocation_free_and_invalidate_once(){
    invalidate_theme();
    let first=[1,2,3,255];
    with_theme_solid(0,first,|_|{});
    let hit=cache_tests::count_allocations(||{
        for _ in 0..100{with_theme_solid(0,first,|buffer|{std::hint::black_box(buffer);});}
    });
    assert_eq!(hit,[0,0,0]);
    invalidate_theme();
    THEME_SOLIDS.with(|cache|assert!(cache.borrow()[0].is_none()));
    let second=[9,8,7,255];
    with_theme_solid(0,second,|_|{});
    THEME_SOLIDS.with(|cache|assert_eq!(cache.borrow()[0].as_ref().unwrap().0,second));
}
fn update_slider(buffer: &mut MemoryRenderBuffer, row: usize, key: PanelKeyRef<'_>, font: &fontdue::Font) {
    let (x, y, patch) = mywm::ui::slider_patch(row, key.values[row], key.muted, font, key.raster);
    let stride = 400 * key.raster as usize * 4;
    let width = patch.width() as usize * 4;
    buffer.render().draw(|bytes| {
        let start = y as usize * stride + x as usize * 4;
        for (dst, src) in bytes[start..].chunks_mut(stride).zip(patch.data().chunks_exact(width)) {
            dst[..width].copy_from_slice(src);
        }
        Ok::<_, std::convert::Infallible>(vec![Rectangle::new(
            (x as i32, y as i32).into(), (patch.width() as i32, patch.height() as i32).into(),
        )])
    }).unwrap();
}

#[test]
fn slider_patch_matches_full_panel() {
    let font = mywm::ui::font().expect("installed fixture font");
    for raster in [1, 2] {
        let mut key = PanelKeyRef {
            sharing: false, muted: Some(true), mic_muted: Some(false), audio_hover: None,
            radios: [(true, "Network"), (false, "Off")], raster, selected: 0, status: "No battery",
            values: [Some(99), None, Some(200)], players: (0, 0), media: None,
        };
        let radios = key.owned().radios;
        let full = |values| mywm::ui::quick_panel(&crate::panel::ROWS, key.status, &radios, false,
            key.players, values, key.muted, key.mic_muted, None, 0, &font, raster, None);
        let mut buffer = pixels(full(key.values), raster);
        assert_eq!(key.changed_slider(key), None);
        assert_eq!(key.changed_slider(PanelKeyRef { values: [None; 3], ..key }), None);
        for (row, value) in [(0, Some(0)), (1, Some(77)), (2, Some(13)), (0, None), (2, Some(200))] {
            let old = key;
            key.values[row] = value;
            assert_eq!(key.changed_slider(old), Some(row));
            assert_eq!(key.changed_slider(PanelKeyRef { selected: 1, ..old }), None);
            let hover = Some(mywm::ui::Control::Microphone);
            assert_eq!((PanelKeyRef { audio_hover: hover, ..key }).changed_slider(
                PanelKeyRef { audio_hover: hover, ..old }), None);
            update_slider(&mut buffer, row, key, &font);
            let expected = full(key.values);
            buffer.render().draw(|bytes| {
                assert!(bytes == expected.data(), "row={row} value={value:?} scale={raster}");
                Ok::<_, std::convert::Infallible>(vec![])
            }).unwrap();
        }
    }
}

// Keep a single GPU texture while sliders, progress or the countdown change.
fn update_pixels(
    previous: Option<MemoryRenderBuffer>,
    pix: tiny_skia::Pixmap,
    raster: u32,
) -> MemoryRenderBuffer {
    let Some(mut buffer) = previous else {
        return pixels(pix, raster);
    };
    let size = (pix.width() as i32, pix.height() as i32);
    {
        let mut ctx = buffer.render();
        ctx.resize(size);
        ctx.draw(|bytes| {
            let stride = size.0 as usize * 4;
            let mut first = size.1;
            let mut last = 0;
            for (i, (dst, src)) in bytes
                .chunks_exact_mut(stride)
                .zip(pix.data().chunks_exact(stride))
                .enumerate()
            {
                if dst != src {
                    dst.copy_from_slice(src);
                    first = first.min(i as i32);
                    last = i as i32 + 1;
                }
            }
            Ok::<_, std::convert::Infallible>(if last > first {
                vec![Rectangle::new(
                    (0, first).into(),
                    (size.0, last - first).into(),
                )]
            } else {
                vec![]
            })
        })
        .unwrap();
    }
    buffer
}
// Both tiny-skia and decoded XCursor frames already own tightly packed
// premultiplied RGBA. Give Smithay that allocation with a single owner so
// subsequent row updates can still mutate it in place.
pub(crate) fn owned_rgba(bytes: Vec<u8>, size: (i32, i32), raster: u32) -> MemoryRenderBuffer {
    use smithay::backend::renderer::element::memory::MemoryBuffer;
    let memory = MemoryBuffer::from_shared_rgba(std::sync::Arc::new(bytes), size)
        .expect("validated RGBA dimensions");
    MemoryRenderBuffer::from_memory(memory, raster as i32, Transform::Normal, None)
}

fn pixels(pix: tiny_skia::Pixmap, raster: u32) -> MemoryRenderBuffer {
    let size = (pix.width() as i32, pix.height() as i32);
    owned_rgba(pix.take(), size, raster)
}

#[test]
fn raster_storage_transfers_once_and_remains_writable() {
    let mut pix = tiny_skia::Pixmap::new(13, 7).unwrap();
    pix.fill(tiny_skia::Color::from_rgba8(231, 100, 27, 160));
    let original = pix.data().as_ptr();
    let mut expected = pix.clone();
    let mut buffer = pixels(pix, 2);
    for row in [None, Some(0), Some(6)] {
        if let Some(y) = row {
            expected.data_mut()[y * 13 * 4..(y + 1) * 13 * 4].fill(0);
            buffer = update_pixels(Some(buffer), expected.clone(), 2);
        }
        buffer.render().draw(|bytes| {
            assert_eq!(bytes.as_ptr(), original);
            assert_eq!(bytes, expected.data());
            Ok::<_, std::convert::Infallible>(vec![])
        }).unwrap();
    }
}
// The cached raster already owns its exact title/rows. A warm clipboard
// menu can compare the borrowed query and immutable matching revision before
// recreating any of those strings. Thumbnail readiness remains independent.
fn clipboard_menu_key_matches(key: &MenuKey, query: &str, selected: usize,
    raster: u32, revision: u64, ready: u16) -> bool {
    key.0.strip_prefix("Clipboard history: ") == Some(query)
        && (key.2, key.3, key.4, key.5) == (selected, raster, revision, ready)
}
#[test]
fn clipboard_menu_raster_key_hit_allocates_no_text() {
    let key = ("Clipboard history: MiXeD".to_owned(), vec!["a".to_owned()], 2, 1, 7, 1);
    let count = crate::render::cache_tests::count_allocations(|| {
        for _ in 0..100 {
            assert!(clipboard_menu_key_matches(&key, "MiXeD", 2, 1, 7, 1));
            assert!(!clipboard_menu_key_matches(&key, "mixed", 2, 1, 7, 1));
            assert!(!clipboard_menu_key_matches(&key, "MiXeD", 3, 1, 7, 1));
            assert!(!clipboard_menu_key_matches(&key, "MiXeD", 2, 2, 7, 1));
            assert!(!clipboard_menu_key_matches(&key, "MiXeD", 2, 1, 8, 1));
            assert!(!clipboard_menu_key_matches(&key, "MiXeD", 2, 1, 7, 0));
        }
    });
    assert_eq!(count, [0; 3]);
}
fn menu_buffer(
    key: MenuKey,
    font: &fontdue::Font,
    decorate: impl FnOnce(&mut tiny_skia::Pixmap),
) -> MemoryRenderBuffer {
    SUBMENU.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some((old, b)) = cache.as_ref() {
            if *old == key {
                return b.clone();
            }
        }
        let rows: Vec<_> = key.1.iter().map(String::as_str).collect();
        let mut pix = mywm::ui::menu(
            mywm::theme::system_theme(),
            &key.0,
            &rows,
            key.2.min(9),
            font,
            key.3,
        );
        decorate(&mut pix);
        let buffer = update_pixels(
            cache.take().filter(|(k, _)| k.3 == key.3).map(|(_, b)| b),
            pix,
            key.3,
        );
        *cache = Some((key, buffer.clone()));
        buffer
    })
}
pub fn overlays(
    state: &mut MyWm,
    renderer: &mut GlesRenderer,
    output: &Output,
    font: &Option<fontdue::Font>,
    cursor: bool,
    tint: bool,
) -> Vec<MemoryRenderBufferRenderElement<GlesRenderer>> {
    PREVIEW_WAKE.with(|wake|*wake.borrow_mut()=Some(state.loop_signal.clone()));
    ACTIVE_NOTICE_RETRY.with(|r|r.set(false));
    if state.locked||drawer_open(state)||state.notices.is_none(){ACTIVE_NOTICES.with(|c|c.borrow_mut().take());}
    if let Some(frame) = state.pending_frame.take() {
        submit_capture(state, frame);
    }
    LOCK_CACHE.with(|c| *c.borrow_mut() = None);
    // Keep each texture only while its surface is visible.
    let closed = state.locked || !drawer_open(state);
    if closed || state.clipboard_menu.is_none() {
        state.clipboard_menu_cache.clear();
    }
    if closed || !state.submenu_open() {
        SUBMENU.with(|c| *c.borrow_mut() = None);
    }
    if closed || state.settings_menu.is_none() {
        SETTINGS_CACHE.with(|c| *c.borrow_mut() = None);
    }
    if closed || state.menu.is_none() || state.submenu_open() || state.settings_menu.is_some() {
        LAUNCHER_CACHE.with(|c| *c.borrow_mut() = None);
    }
    if closed {
        PANEL_CACHE.with(|c| *c.borrow_mut() = None);
        REGIONS.with(|c| *c.borrow_mut() = Default::default());
    } else if !state.history_expanded && state.wireless_menu.is_none() {
        REGIONS.with(|c| c.borrow_mut()[3] = None);
    }
    let theme = mywm::theme::system_theme();
    let scale = output.current_scale().fractional_scale();
    let raster = (scale.ceil() as u32).max(1);
    let Some(geometry)=state.space.output_geometry(output) else {state.capture_flash=None;prune_preview_owner_change(state);state.share.update_display_safe(false);return Vec::new();};
    let size=geometry.size;
    if size.w<=0||size.h<=0{state.capture_flash=None;prune_preview_owner_change(state);state.share.update_display_safe(false);return Vec::new();}
    let mut private_overlay=drawer_open(state)||state.history_expanded||state.selecting||state.frozen.is_some()||
        state.drag.is_some()||state.dnd.is_some();
    let mut overlays = Vec::new();
    // The first capture frame includes the live drawer; subsequent frames
    // show only selection UI over the already-composited snapshot.
    if state.frozen.is_none() {
        let (sx, sy, sfit) = crate::panel::submenu_geometry(size.w, size.h);
        let submenu_size =
            Some((((640. * sfit).round() as i32).max(1), ((456. * sfit).round() as i32).max(1)).into());
        let submenu_src = Some(Rectangle::from_size((640., 456.).into()));
        if let (Some(m), Some(font)) = (&state.wireless_menu, font) {
            let v = crate::panel::HistoryView::new_scaled(size.w, size.h, true, raster);
            let raster=v.raster;
            let fit = v.fit;
            let on = state.radios[m.bluetooth as usize].on == Some(true);
            let count = crate::panel::wireless_rows(v.height);
            let first = m.first.min(m.rows.len().saturating_sub(count));
            let status = if let Some(p) = &m.password {
                format!(
                    "{}  {}│",
                    if m.bluetooth {
                        "Optional PIN"
                    } else {
                        "Password"
                    },
                    "•".repeat(p.chars().count())
                )
            } else if m.busy {
                "Working…".into()
            } else if !on {
                "Turn on to see available connections".into()
            } else if m.rows.is_empty() && m.status.starts_with("Choose") {
                "No networks found. Scan to try again.".into()
            } else {
                m.status.clone()
            };
            let mut rows: Vec<_> = m
                .rows
                .iter()
                .skip(first)
                .take(if on { count } else { 0 })
                .map(crate::wireless::Entry::row)
                .collect();
            rows.push((
                format!(
                    "wireless/{}/{first}/{}/{}/{on}/{}/{}",
                    v.width,
                    m.selected,
                    m.rows.len(),
                    m.password.is_some(),
                    m.busy
                ),
                status.clone(),
            ));
            // The single background pixel covers the page. Allocate only visible content.
            let drawn_height = if m.rows.len() > count && on {
                v.height
            } else {
                (100 + 62 * (rows.len() - 1) as u32).min(v.height)
            };
            let b = region(3, (rows, m.bluetooth, raster, drawn_height), |k| {
                mywm::ui::wireless_panel(
                    font,
                    raster,
                    v.width,
                    drawn_height,
                    m.bluetooth,
                    on,
                    &status,
                    &k.0[..k.0.len() - 1],
                    m.selected,
                    first,
                    m.rows.len(),
                    m.password.is_some(),
                    m.busy,
                )
            });
            if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (v.x * scale, v.y * scale),
                &b,
                None,
                Some(Rectangle::from_size(
                    (v.width as f64, drawn_height as f64).into(),
                )),
                Some(
                    (
                        ((v.width as f64 * fit).round() as i32).max(1),
                        ((drawn_height as f64 * fit).round() as i32).max(1),
                    )
                        .into(),
                ),
                Kind::Unspecified,
            ) {
                overlays.push(e);
            }
        }
        if let Some(font) = font {
            if state.logout_confirm || state.timer_menu.is_some() {
                let mut h = 122.;
                let b = if let Some(page) = state.timer_menu {
                    let capacity = crate::panel::clock_rows(
                        size.h as f64 / crate::panel::timer_geometry(size.w, size.h).2,
                    );
                    use crate::panel::{duration_label, epoch, format_time};
                    let c = &state.clock_app;
                    let now = epoch();
                    let elapsed = c.elapsed();
                    let count = if page == 3 {
                        c.laps.len()
                    } else {
                        state.timers.len()
                    };
                    let offset = (c.offset.min(count.saturating_sub(1)) / capacity) * capacity;
                    let value = match page {
                        0 => format_time(now, c"%H:%M:%S"),
                        1 => format!("{:02}:{:02}", c.alarm[0], c.alarm[1]),
                        2 => duration_label(c.seconds()),
                        _ => format!(
                            "{}.{:01}",
                            duration_label(elapsed.as_secs()),
                            elapsed.subsec_millis() / 100
                        ),
                    };
                    let label = match page {
                        0 => format_time(now, c"%A, %d %B"),
                        1 => "Alarm  ·  24-hour time".into(),
                        2 => "Countdown".into(),
                        _ if c.started.is_some() => "Running".into(),
                        _ if elapsed.is_zero() => "Ready".into(),
                        _ => "Paused".into(),
                    };
                    let mut rows = vec![
                        value,
                        label,
                        format!(
                            "{} / {}",
                            offset / capacity + 1,
                            count.div_ceil(capacity).max(1)
                        ),
                        c.message.clone(),
                    ];
                    if page == 3 {
                        for (i, d) in c.laps.iter().enumerate().rev().skip(offset).take(capacity) {
                            rows.push(format!(
                                "Lap {}|{}.{:02}",
                                i + 1,
                                duration_label(d.as_secs()),
                                d.subsec_millis() / 10
                            ));
                        }
                    } else {
                        for &t in state.timers.iter().skip(offset).take(capacity) {
                            rows.push(format!(
                                "{}|In {}",
                                format_time(t, c"%a  %H:%M:%S"),
                                duration_label(t.saturating_sub(now))
                            ));
                        }
                    }
                    h = mywm::ui::clock_height(rows.len()) as f64;
                    menu_buffer(
                        (format!("Clock:{page}"), rows, c.field, raster, 0, 0),
                        font,
                        |_| {},
                    )
                } else {
                    let title = if state.power_action == 15 {
                        "Power:boot"
                    } else {
                        "Power:confirm"
                    };
                    menu_buffer(
                        (title.into(), vec![state.power_title()], 0, raster, 0, 0),
                        font,
                        |_| {},
                    )
                };
                let (sx, sy, sfit) = if state.timer_menu.is_some() {
                    crate::panel::timer_geometry(size.w, size.h)
                } else {
                    (sx, sy, sfit)
                };

                // Split the clock texture so the tabs stay at the top while the dial
                // centres vertically, without allocating a display-sized texture.
                let timer_parts = [
                    (0., 0., 640., 64., 0.),
                    (0., 64., 372., 392., (size.h as f64 - 456. * sfit) / 2.),
                    (372., 64., 268., h - 64., 0.),
                ];
                let menu_parts = [(0., 0., 640., h, 0.)];
                let parts = if state.timer_menu.is_some() {
                    &timer_parts[..]
                } else {
                    &menu_parts[..]
                };
                for &(x, y, w, h, dy) in parts {
                    let dest=((w*sfit).round() as i32,(h*sfit).round() as i32);
                    if dest.0<=0||dest.1<=0||w<=0.||h<=0. {continue;}
                    if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        ((sx + x * sfit) * scale, (sy + y * sfit + dy) * scale),
                        &b,
                        None,
                        Some(Rectangle::new((x, y).into(), (w, h).into())),
                        Some(dest.into()),
                        Kind::Unspecified,
                    ) {
                        overlays.push(e);
                    }
                }
            }
        }
        let drawer = crate::panel::Drawer::new(size.w, size.h);
        let fit = drawer.fit;
        let shell = quick_panel_visible(state);
        if let (true, Some(font)) = (shell, font) {
            let i = state.quick_panel.unwrap_or(99);
            let status = state.battery.as_str();
            let sharing = state.share.active();
            let mut values = state.panel_values;
            let (muted,level)=state.control_jobs.confirmed_audio_value(
                mywm::ui::Control::Volume,state.audio_receipt_epochs[0],
                Some((mywm::controls::speaker_muted(),values[2]))).unwrap_or((None,None));
            values[2]=level;
            let mic_muted=state.control_jobs.confirmed_audio_value(mywm::ui::Control::Microphone,state.audio_receipt_epochs[1],mywm::controls::mic_muted());
            let audio_hover=if state.quick_panel.is_some()&&fit>0.{
                state.pointer_seat().get_pointer().and_then(|pointer|{
                    let pos=pointer.current_location()-geometry.loc.to_f64();
                    crate::panel::audio_mute_hit((pos.x-drawer.right)/fit,(pos.y-drawer.top)/fit)
                })
            }else{None};
            let radios: [(bool, &str); 2] = std::array::from_fn(|j| (
                state.radios[j].on == Some(true),
                if state.radio_pending[j] { "Updating…" } else { state.radios[j].label.as_str() },
            ));
            let players = (state.media_index(), state.media_players.len());
            let media = state.media.as_ref().map(|m| (
                m.bus.as_str(),m.title.as_str(),m.artist.as_str(),m.playing,m.position,m.duration,m.artwork_key,
            ));
            let incoming = PanelKeyRef {
                sharing, muted, mic_muted, audio_hover, radios, raster, selected: i, status, values, players, media,
            };
            let buffer = PANEL_CACHE.with(|cache| {
                let mut cache = cache.borrow_mut();
                if let Some((k, b)) = cache.as_mut() {
                    let old = k.borrowed();
                    if old == incoming {
                        return b.clone();
                    }
                    if let Some(row) = incoming.changed_slider(old) {
                        update_slider(b, row, incoming, font);
                        k.values = values;
                        return b.clone();
                    }
                }
                let key = incoming.owned();
                let pix = mywm::ui::quick_panel(
                    &crate::panel::ROWS,
                    status,
                    &key.radios,
                    key.sharing,
                    key.players,
                    values,
                    muted,mic_muted,audio_hover,
                    i,
                    font,
                    raster,
                    state.media.as_ref().map(|m| {
                        (
                            m.bus.as_str(),
                            m.title.as_str(),
                            m.artist.as_str(),
                            m.playing,
                            m.position,
                            m.duration,
                            m.artwork.as_deref(),
                        )
                    }),
                );
                let buffer = update_pixels(
                    cache
                        .take()
                        .filter(|(old, _)| old.raster == raster)
                        .map(|(_, b)| b),
                    pix,
                    raster,
                );
                *cache = Some((key, buffer.clone()));
                buffer
            });
            if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (drawer.right * scale, drawer.top * scale),
                &buffer,
                None,
                Some(Rectangle::from_size(
                    (400., mywm::ui::PANEL_HEIGHT as f64).into(),
                )),
                Some(
                    (
                        (400. * fit).round() as i32,
                        (mywm::ui::PANEL_HEIGHT as f64 * fit).round() as i32,
                    )
                        .into(),
                ),
                Kind::Unspecified,
            ) {
                overlays.push(e);
            }
        }

        if !shell {
            state.history_cache = Default::default();
        }
        if let (true, Some(font)) = (shell, font) {
            let mut regions:[Option<_>;5]=std::array::from_fn(|_|None);
            let slot = state
                .clipboard
                .current
                .as_ref()
                .filter(|(_, image)| *image)
                .and_then(|(bytes, _)| preview(bytes));
            let img = slot.as_ref().and_then(|s| s.get()).and_then(|v| v.as_ref());
            let clip = clipboard_region(
                ClipboardRegionKey{generation:state.clipboard_generation,image_present:img.is_some(),raster,height:mywm::ui::CLIP_HEIGHT},
                || {
                    let label = state
                        .clipboard
                        .current
                        .as_ref()
                        .map(|(b, image)| {
                            if *image {
                                format!("Image · {} KB", b.len() / 1024)
                            } else {
                                String::from_utf8_lossy(&b[..b.len().min(1024)]).into_owned()
                            }
                        })
                        .unwrap_or_default();
                    mywm::ui::clipboard_section(font, raster, &label, img)
                },
            );
            regions[0]=Some((
                clip,
                drawer.right,
                mywm::ui::PANEL_HEIGHT as f64 * fit,
                mywm::ui::CLIP_HEIGHT as f64,
                400.,
                fit,
            ));
            for expanded in [false, true] {
                let notifications = !expanded || state.history_notifications;
                if expanded && !state.history_expanded {
                    continue;
                }
                let view_geom = crate::panel::HistoryView::new_scaled(size.w, size.h, expanded, raster);
                if (view_geom.width as f64*view_geom.fit).round()<1. {continue;}
                let history_raster=view_geom.raster;
                let h = view_geom.height;
                let offset = if expanded == state.history_expanded {
                    state.history_position()
                } else {
                    0
                };
                let notices = state.notices.clone();
                let clipboard_revision=state.clipboard_generation;
                let layout = state.history_layout(expanded);
                let total = layout.total;
                let h = if expanded {
                    h.min((total + 180).min(u32::MAX as usize) as u32)
                } else {
                    h
                };
                let view = h.saturating_sub(mywm::ui::history_header(expanded)) as usize;
                let offset = offset.min(total.saturating_sub(view));
                let first = layout.ends.partition_point(|&end| end <= offset);
                let end = (layout.ends.partition_point(|&end| end < offset + view) + 1)
                    .min(layout.rows.len());
                let top = if first == 0 {
                    0
                } else {
                    layout.ends[first - 1]
                };
                let revision=if notifications{notices.as_ref().map_or(0,|s|s.revision())}else{clipboard_revision};
                let query=layout.query();
                let meta=HistoryMeta{notifications,expanded,raster:history_raster,height:h,width:view_geom.width,offset,top,total,revision};
                let history=history_region(if expanded{3}else{0},meta,query,&layout.rows[first..end],|id| {
                    if !notifications{return None;}
                    let bytes=notices.as_ref()?.image(id)?;
                    preview(&bytes)
                },|rows,icons|mywm::ui::history_panel(view_geom.width,font,history_raster,h,notifications,rows,
                    &icons.iter().map(|slot|slot.as_ref()?.get()?.as_ref()).collect::<Vec<_>>(),
                    query,offset,expanded,top,total));
                regions[1+expanded as usize]=Some((
                    history,
                    view_geom.x,
                    view_geom.y,
                    h as f64,
                    view_geom.width as f64,
                    view_geom.fit,
                ));
            }
            if !state.history_expanded && state.settings_menu.is_none() && !state.submenu_open() {
                let clock = clock_region(crate::panel::clock_text(),raster,font,state.active_workspace,mywm::ui::workspace_header_page(state.active_workspace,state.workspace_page));
                regions[3]=Some((clock,size.w as f64/2.-200.*fit,0.,64.,400.,fit));
                let running=running_region(state,raster,font);
                regions[4]=Some((running,0.,0.,64.,400.,fit));
            }
            for (buf, x, y, height, width, fit) in regions.into_iter().flatten() {
                let dest=((width*fit).round() as i32,(height*fit).ceil() as i32);
                if dest.0<=0||dest.1<=0 {continue;}
                if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    (x * scale, y * scale),
                    &buf,
                    None,
                    Some(Rectangle::from_size((width, height).into())),
                    Some(dest.into()),
                    Kind::Unspecified,
                ) {
                    overlays.push(e);
                }
            }
        }
        if let (Some(i), Some(font)) = (state.settings_menu, font) {
            let fit = drawer.settings_fit;
            let dest = (((960. * fit).round() as i32).max(1), ((620. * fit).round() as i32).max(1));
            let raster = ((dest.0 as f64 * scale).round() as u32).max(1);
            let pixel_h = ((dest.1 as f64 * scale).round() as u32).max(1);
            let mut rows = state.settings_rows();
            if let Some(start) = state.mode_list.filter(|_| i == mywm::ui::DISPLAY_MODE_ROW) {
                if let Some(o) = state.space.outputs().next() {
                    while rows.len() < mywm::ui::SETTINGS_PAGES[3] {
                        rows.push(String::new());
                    }
                    for m in o.modes().iter().skip(start).take(5) {
                        rows.push(format!(
                            "mode:{}{} × {}   {:.2} Hz",
                            if Some(*m) == o.current_mode() {
                                "• "
                            } else {
                                ""
                            },
                            m.size.w,
                            m.size.h,
                            m.refresh as f64 / 1000.
                        ));
                    }
                }
            }
            let buffer = SETTINGS_CACHE.with(|cell| {
                let mut cache = cell.borrow_mut();
                if let Some(((prev, j, r, h), buf)) = cache.as_ref() {
                    if *prev == rows && *j == i && *r == raster && *h==pixel_h {
                        return buf.clone();
                    }
                }
                let pix = mywm::ui::settings(&rows, i, font, raster, pixel_h);
                let buffer = update_pixels(cache.take().map(|(_, buf)| buf), pix, 1);
                *cache = Some(((rows, i, raster,pixel_h), buffer.clone()));
                buffer
            });
            let footer = ((52. * fit).round() as i32).clamp(0,dest.1-1);
            let split = (dest.1 - footer) as f64 / dest.1 as f64 * pixel_h as f64;
            for (src_y, src_h, y, h) in [
                (0., split, 0, dest.1 - footer),
                (split, pixel_h as f64 - split, size.h - footer, footer),
            ] {
                if h<=0 || src_h<=0. {continue;}
                if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    (drawer.settings_x * scale, y as f64 * scale),
                    &buffer,
                    None,
                    Some(Rectangle::new(
                        (0., src_y).into(),
                        (raster as f64, src_h).into(),
                    )),
                    Some((dest.0, h).into()),
                    Kind::Unspecified,
                ) {
                    overlays.push(e);
                }
            }
        }
        if state.settings_menu.is_some() {
            // Reuse the former one-pixel divider texture as the sidebar
            // backing; the rest of the settings area uses the view role.
            with_theme_solid(0,mywm::theme::snapshot().window,|b| {
                if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    (0., 0.),
                    b,
                    None,
                    Some(Rectangle::from_size((1., 1.).into())),
                    Some((((drawer.settings_x + 250. * drawer.settings_fit).round() as i32).max(1), size.h).into()),
                    Kind::Unspecified,
                ) {
                    overlays.push(e);
                }
            });
        }
        if state.timer_menu.is_some()
            || state.settings_menu.is_some()
            || state.history_expanded
            || state.wireless_menu.is_some()
        {
            let roles=mywm::theme::snapshot();
            with_theme_solid(1,if state.settings_menu.is_some(){roles.view}else{roles.window},|b| {
                if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    (0., 0.),
                    b,
                    None,
                    Some(Rectangle::from_size((1., 1.).into())),
                    Some((drawer.right.ceil() as i32, size.h).into()),
                    Kind::Unspecified,
                ) {
                    overlays.push(e);
                }
            });
        }
        if let (Some((query, selected)), Some(font)) = (
            state
                .menu
                .as_ref()
                .filter(|_| state.settings_menu.is_none() && !state.submenu_open()),
            &font,
        ) {
            let cells = LAUNCHER_CACHE.with(|cell| {
                let mut cache = cell.borrow_mut();
                if let Some((old, b)) = cache.as_ref() {
                    if launcher_matches(old, query, *selected, raster, drawer.cols, drawer.rows, state.app_revision) {
                        return b.clone();
                    }
                }
                let key = (
                    query.clone(),
                    *selected,
                    raster,
                    drawer.cols,
                    drawer.rows,
                    state.app_revision,
                );
                let cells = launcher_page(
                    &key,
                    cache.as_ref().map(|(old, buffers)| (old, buffers.as_ref())),
                    mywm::launcher::matching(state.app_refresh.items(&state.apps), query),
                    |count| pixels(mywm::ui::app_search(
                        query, count, !state.app_refresh.ready(), font, raster,
                    ), raster),
                    |app, selected| pixels(mywm::ui::app_cell(
                        &app.name, state.app_icons.get(&app.icon).map(|icon| icon.as_ref()),
                        selected, font, raster,
                    ), raster),
                );
                let cells: LauncherCells = cells.into();
                *cache = Some((key, cells.clone()));
                cells
            });
            for (i, b) in cells.iter().enumerate() {
                let ((x, y), w, h) = if i == 0 {
                    (
                        (
                            ((size.w as f64 - 640. * fit) / 2.).min(drawer.right - 652. * fit),
                            drawer.bottom,
                        ),
                        640.,
                        64.,
                    )
                } else {
                    (drawer.cell(i - 1), 136., 110.)
                };
                let dest=((w*fit).round() as i32,(h*fit).round() as i32);
                if dest.0<=0||dest.1<=0 {continue;}
                if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    (x * scale, y * scale),
                    b,
                    None,
                    Some(Rectangle::from_size((w, h).into())),
                    Some(dest.into()),
                    Kind::Unspecified,
                ) {
                    overlays.push(e);
                }
            }
        }
        if let (Some(selected), Some(font)) = (state.clipboard_menu, &font) {
            let matches=state.clipboard_menu_cache.matches(&state.clipboard,state.clipboard_generation,&state.history_query);
            let revision=matches.revision();
            let indices:smallvec::SmallVec<[usize;10]>=matches.window(selected.saturating_sub(9),10).collect();
            let mut slots:smallvec::SmallVec<[Option<Preview>;10]>=smallvec::SmallVec::new();
            let mut ready=0u16;
            for &i in &indices {
                let icon=state.clipboard.is_image(i).then(||clipboard_preview(&state.clipboard.history[i],26*raster)).flatten();
                if icon.is_some(){ready|=1<<slots.len();}
                slots.push(icon);
            }
            let cached=SUBMENU.with(|cell|cell.borrow().as_ref().and_then(|(key,buffer)|
                clipboard_menu_key_matches(key,&state.history_query,selected,raster,revision,ready).then(||buffer.clone())));
            let buffer=cached.unwrap_or_else(|| {
                let rows=indices.iter().map(|&i|{
                    let b=&state.clipboard.history[i];
                    if state.clipboard.is_image(i){format!("Image • {} KB",b.len()/1024)}
                    else{b.with_hot(|bytes|String::from_utf8_lossy(bytes).chars().take(80).map(|c|if c.is_control(){' '}else{c}).collect()).unwrap_or_default()}
                }).collect();
                menu_buffer((format!("Clipboard history: {}",state.history_query),rows,selected,raster,revision,ready),font,|pix|{
                    let icons:smallvec::SmallVec<[Option<&tiny_skia::Pixmap>;10]>=slots.iter().map(|slot|slot.as_ref()?.get()?.as_ref()).collect();
                    mywm::ui::menu_icons(pix,&icons,raster);
                })
            });
            if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (sx * scale, sy * scale),
                &buffer,
                None,
                submenu_src,
                submenu_size,
                Kind::Unspecified,
            ) {
                overlays.push(element);
            }
        }
        if let (Some(service), Some(font)) = (&state.notices, &font) {
            let panels = if state.notice_history {
                let (_, entries) = service.search_visible(
                    state.notice_selected.saturating_sub(9),
                    10,
                    true,
                    &state.history_query,
                );
                let rows: Vec<String> = entries
                    .into_iter()
                    .map(|(_, title, body, active)| {
                        format!("{}{} — {}", if active { "• " } else { "" }, title, body)
                    })
                    .collect();
                vec![(
                    menu_buffer(
                        (
                            format!("Notifications • {}", state.history_query),
                            rows,
                            state.notice_selected,
                            raster,
                            0,
                            0,
                        ),
                        font,
                        |_| {},
                    ),
                    (sx.round() as i32, sy.round() as i32),
                )]
            } else if drawer_open(state) {
                vec![]
            } else {
                active_notice_buffers(service,active_notice_limit(size.h),raster,theme,font,|i,buffer|{
                    let rect=active_notice_rect(size.w,i);
                    if let Ok(element)=MemoryRenderBufferRenderElement::from_buffer(renderer,(rect.loc.x as f64*scale,rect.loc.y as f64*scale),buffer,None,None,None,Kind::Unspecified){
                        overlays.push(element);
                        private_overlay=true;
                    }
                });
                vec![]
            };
            for (buffer, (x, y)) in panels {
                if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    (x as f64 * scale, y as f64 * scale),
                    &buffer,
                    None,
                    if state.notice_history {
                        submenu_src
                    } else {
                        None
                    },
                    if state.notice_history {
                        submenu_size
                    } else {
                        None
                    },
                    Kind::Unspecified,
                ) {
                    overlays.push(element);
                }
            }
        }
        if let Some((kind, value, until)) = state.osd {
            if std::time::Instant::now() < until {
                let value=match kind {
                    mywm::ui::Control::Microphone|mywm::ui::Control::Volume=>{
                        let j=usize::from(kind==mywm::ui::Control::Microphone);
                        state.control_jobs.confirmed_audio_value(kind,state.audio_receipt_epochs[j],Some(value)).unwrap_or(255)
                    }
                    _=>value,
                };
                let raster = scale.ceil() as u32;
                let buffer = OSD_CACHE.with(|cache| {
                    let mut cache = cache.borrow_mut();
                    let key = (kind, value, raster, value!=255&&kind==mywm::ui::Control::Volume&&mywm::controls::muted());
                    if let Some((k, b)) = cache.as_ref() {
                        if *k == key {
                            return b.clone();
                        }
                    }
                    let pix = mywm::ui::slider(theme, kind, value, font.as_ref(), raster);
                    let buffer = pixels(pix, raster);
                    *cache = Some((key, buffer.clone()));
                    buffer
                });
                if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    (
                        ((size.w - 240) / 2) as f64 * scale,
                        (size.h - 48).max(0) as f64 * scale,
                    ),
                    &buffer,
                    None,
                    None,
                    None,
                    Kind::Unspecified,
                ) {
                    overlays.insert(0, element);
                }
            } else {
                cancel_osd(state);
            }
        }
    }
    if state.selecting && state.frozen.is_some() {
        let rect = state
            .selection_start
            .zip(state.selection_end)
            .map(|(a, b)| {
                (
                    a.x.min(b.x) as i32,
                    a.y.min(b.y) as i32,
                    a.x.max(b.x) as i32,
                    a.y.max(b.y) as i32,
                )
            });
        let mut label = None;
        if let (Some((l, t, r, b)), Some(font)) = (rect, font.as_ref()) {
            let (w, h) = state
                .selection_start
                .zip(state.selection_end)
                .and_then(|(a, b)| {
                    mywm::capture::region(
                        a.x,
                        a.y,
                        b.x,
                        b.y,
                        scale,
                        output.current_mode()?.size.w as u32,
                        output.current_mode()?.size.h as u32,
                    )
                })
                .map(|(_, _, w, h)| (w, h))
                .unwrap_or_default();
            let pix = mywm::ui::capture_label(font, w, h, raster);
            let buffer = pixels(pix, raster);
            let (x, y) = mywm::ui::capture_label_origin(l, t, r, b, size.w, size.h);
            if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (x as f64 * scale, y as f64 * scale),
                &buffer,
                None,
                None,
                None,
                Kind::Unspecified,
            ) {
                label = Some(e);
            }
        }
        let mut boxes = Vec::new();
        let roles=mywm::theme::snapshot();
        if let Some((l, t, r, b)) = rect {
            boxes.extend(
                [
                    (0, 0, size.w, t),
                    (0, b, size.w, size.h - b),
                    (0, t, l, b - t),
                    (r, t, size.w - r, b - t),
                ]
                .map(|r| (r, [0, 0, 0, 110])),
            );
            boxes.extend(
                [
                    (l, t, r - l, 2),
                    (l, b - 2, r - l, 2),
                    (l, t, 2, b - t),
                    (r - 2, t, 2, b - t),
                ]
                .map(|r| (r, roles.accent)),
            );
            for x in [l, (l + r) / 2, r] {
                for y in [t, (t + b) / 2, b] {
                    if x != (l + r) / 2 || y != (t + b) / 2 {
                        boxes.push(((x - 3, y - 3, 7, 7), roles.selected_text));
                    }
                }
            }
        } else {
            boxes.push(((0, 0, size.w, size.h), [0, 0, 0, 110]));
        }
        for ((x, y, w, h), color) in boxes {
            if w <= 0 || h <= 0 {
                continue;
            }
            let buffer = MemoryRenderBuffer::from_slice(
                &color,
                smithay::backend::allocator::Fourcc::Abgr8888,
                (1, 1),
                1,
                Transform::Normal,
                None,
            );
            if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (x as f64 * scale, y as f64 * scale),
                &buffer,
                None,
                Some(Rectangle::from_size((1., 1.).into())),
                Some((w, h).into()),
                Kind::Unspecified,
            ) {
                overlays.insert(0, e);
            }
        }
        if let Some(e) = label {
            overlays.insert(0, e);
        }
    }

    // A screenshot/selection/lock/frozen scene supersedes an old shutter
    // mark. Retire it even when the hidden overlay is not rendered; a later
    // capture submission creates its own new mark.
    let flash_visible = capture_flash_visible(state);
    if let Some(t) = capture_flash_progress(&mut state.capture_flash, flash_visible, std::time::Instant::now()) {
        // A short, fading shutter mark keeps dark screens dark.
        let a = ((1. - t).powi(2) * 164.) as u8;
        let color = [a / 2, a - a / 4, a, a];
        let buffer = MemoryRenderBuffer::from_slice(
            &color,
            smithay::backend::allocator::Fourcc::Abgr8888,
            (1, 1),
            1,
            Transform::Normal,
            None,
        );
        let width = 96 + (t * 64.) as i32;
        if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            (((size.w - width) / 2) as f64 * scale, 6. * scale),
            &buffer,
            None,
            Some(Rectangle::from_size((1., 1.).into())),
            Some((width, 3).into()),
            Kind::Unspecified,
        ) {
            overlays.insert(0, e);
        }
    }
    let active_workspace=state.active_workspace;
    let bank=mywm::policy::WorkspaceBank::of(active_workspace);
    let (space,workspaces)=(&state.space,&state.workspaces);
    state.share.choose(state.window_order.iter().rev().filter(|w|
        bank.is_some()&&MyWm::capture_membership(space,workspaces,active_workspace,w)==bank).cloned());
    if !state.locked {
        if let Some(mode) = output.current_mode() {
            state.share.auto_start(mode.size, scale);
        }
    }
    let prompt = state.share.prompt();
    if prompt.is_some(){
        // Portal requests can arrive without seat input. Once the new modal
        // is visible, the previous settings gesture cannot own a release.
        state.cancel_settings_drag();
        private_overlay=true;
    }
    if let (Some(font), Some(prompt)) = (font.as_ref(), prompt.filter(|_| state.frozen.is_none())) {
        let (x, y) = crate::cast::origin(size);
        let b = NOTICE.with(|cell| {
            let mut cache = cell.borrow_mut();
            if let Some((app, r, b)) = cache.as_ref() {
                if app == &prompt && *r == raster {
                    return b.clone();
                }
            }
            let b = pixels(mywm::ui::share_notice(font, raster, &prompt), raster);
            *cache = Some((prompt, raster, b.clone()));
            b
        });
        if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            (x * scale, y * scale),
            &b,
            None,
            None,
            None,
            Kind::Unspecified,
        ) {
            overlays.insert(0, e);
        }
    } else {
        NOTICE.with(|c| *c.borrow_mut() = None);
    }
    if cursor {
        if let Some(icon)=crate::cursor::shape(state){
            let pos=state.selection_pointer.filter(|_|state.selecting)
                .unwrap_or_else(||state.pointer_seat().get_pointer().unwrap().current_location());
            let element=crate::cursor::named(renderer,icon,pos,scale).or_else(||{
                MemoryRenderBufferRenderElement::from_buffer(renderer,(pos.x*scale,pos.y*scale),&cursor_buffer(scale.ceil() as u32),None,None,None,Kind::Cursor).ok()
            });
            if let Some(element)=element{overlays.insert(0,element);}
        }
    }
    if tint && drawer_open(state) && state.frozen.is_none() {
        let roles=mywm::theme::snapshot();
        with_theme_solid(2,roles.tinted(roles.window,156),|b| {
            if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (0., 0.),
                b,
                None,
                Some(Rectangle::from_size((1., 1.).into())),
                Some(size),
                Kind::Unspecified,
            ) {
                overlays.push(e);
            }
        });
    }
    state.share.update_display_safe(!private_overlay);
    // Card/region replacement above has released its prior source owners.
    // Only an actual source or presentation-owner transition scans the cache.
    prune_preview_owner_change(state);
    overlays
}
// Read one strip at a time. A single 4K RGBA transfer otherwise pins
// another 32 MiB on the GPU in addition to the scanout buffers.
pub fn read_pixels(
    renderer: &mut GlesRenderer,
    framebuffer: &GlesTarget<'_>,
    region: Rectangle<i32, Physical>,
    native: bool,
) -> Result<(Vec<u8>, bool), Box<dyn std::error::Error>> {
    let mut rgba = Vec::new();
    let width = usize::try_from(region.size.w)?;
    let height = usize::try_from(region.size.h)?;
    let bytes = width.checked_mul(height).and_then(|n| n.checked_mul(4))
        .filter(|&n| n != 0).ok_or("invalid capture dimensions")?;
    rgba.try_reserve_exact(bytes)?;
    let mut flipped = false;
    let rows = (524288 / region.size.w.max(1)).max(1);
    for y in (0..region.size.h).step_by(rows as usize) {
        let part = Rectangle::new(
            (region.loc.x, region.loc.y + y).into(),
            (region.size.w, rows.min(region.size.h - y)).into(),
        );
        let mapping = renderer.copy_framebuffer(
            framebuffer,
            part,
            smithay::backend::allocator::Fourcc::Abgr8888,
        )?;
        flipped = mapping.flipped() ^ native;
        rgba.extend_from_slice(renderer.map_texture(&mapping)?);
        drop(mapping);
        renderer.cleanup_texture_cache()?;
    }
    Ok((rgba, flipped))
}
// Worker backpressure retains the exact frame; a disconnected worker must
// return the remote ID that moved into that frame, not look at the next request.
fn try_capture_job(
    jobs: &std::sync::mpsc::SyncSender<mywm::capture::SharedFrame>,
    frame: mywm::capture::SharedFrame,
) -> Result<Option<mywm::capture::SharedFrame>, Option<u64>> {
    use std::sync::mpsc::TrySendError;
    match jobs.try_send(frame) {
        Ok(()) => Ok(None),
        Err(TrySendError::Full(frame)) => Ok(Some(frame)),
        Err(TrySendError::Disconnected(frame)) => Err(frame.remote),
    }
}

fn finish_failed_capture(
    inflight: &mut bool,
    next: u64,
    result: &mut Option<(u64, Result<std::path::PathBuf, String>)>,
    remote: Option<u64>,
    message: &str,
) {
    if let Some(id) = remote {
        if *inflight && id.wrapping_add(1) == next {
            *inflight = false;
            *result = Some((id, Err(message.to_owned())));
        }
    }
}

fn capture_error(state: &mut MyWm, remote: Option<u64>, message: &str) {
    finish_failed_capture(
        &mut state.ipc_capture_inflight,
        state.ipc_capture_next,
        &mut state.ipc_capture_result,
        remote,
        message,
    );
    eprintln!("Screenshot: {message}");
}

fn submit_capture(state: &mut MyWm, frame: mywm::capture::SharedFrame) {
    match try_capture_job(&state.capture_jobs, frame) {
        Ok(None) => state.capture_flash = Some(std::time::Instant::now()),
        Ok(Some(frame)) => state.pending_frame = Some(frame),
        Err(remote) => capture_error(state, remote, "capture worker disconnected"),
    }
}

// Cancel the current unsubmitted request, not a frame already handed to the
// worker or waiting for queue space. The latter has its own remote ID.
pub(crate) fn fail_capture(state: &mut MyWm, message: &str) {
    state.screenshot = false;
    state.full_shots = 0;
    state.selecting = false;
    state.frozen = None;
    state.capture_region = None;
    state.selection_drag = None;
    state.selection_start = None;
    state.selection_end = None;
    state.selection_pointer = None;
    let remote = state.ipc_capture.take();
    capture_error(state, remote, message);
}

// If the worker exits after accepting a job, its result sender closes too.
// No queued frame (including a compositor-local pending frame) can finish.
pub(crate) fn capture_worker_closed(state: &mut MyWm) {
    state.pending_frame = None;
    if state.ipc_capture_inflight {
        let id = state.ipc_capture_next.wrapping_sub(1);
        capture_error(state, Some(id), "capture worker disconnected");
    }
    if state.screenshot || state.selecting {
        fail_capture(state, "capture worker disconnected");
    }
}

#[test]
fn capture_failure_only_completes_matching_inflight_request_once() {
    let mut inflight = true;
    let mut result = None;
    finish_failed_capture(&mut inflight, 9, &mut result, Some(7), "stale");
    assert!(inflight && result.is_none());
    finish_failed_capture(&mut inflight, 9, &mut result, Some(8), "disconnected");
    assert!(!inflight);
    finish_failed_capture(&mut inflight, 9, &mut result, Some(8), "duplicate");
    assert_eq!(result, Some((8, Err("disconnected".into()))));
}

#[test]
fn capture_queue_preserves_request_identity_on_full_and_disconnect() {
    use mywm::capture::SharedFrame as Frame;
    let make = |remote| Frame {
        rgba: vec![1, 2, 3, 4].into(), width: 1, height: 1, flipped: false,
        crop: (0, 0, 1, 1), copies: 1, remote, clipboard_lock_epoch:7,
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    assert!(matches!(try_capture_job(&tx, make(Some(7))), Ok(None)));
    let Ok(Some(waiting)) = try_capture_job(&tx, make(Some(8))) else {
        panic!("full queue lost capture");
    };
    assert_eq!(waiting.remote, Some(8));
    assert_eq!(waiting.clipboard_lock_epoch,7);
    assert_eq!(rx.recv().unwrap().remote, Some(7));
    drop(rx);
    assert!(matches!(try_capture_job(&tx, waiting), Err(Some(8))));
    assert!(matches!(try_capture_job(&tx, make(None)), Err(None)));
}

pub fn capture(
    state: &mut MyWm,
    renderer: &mut GlesRenderer,
    framebuffer: &GlesTarget<'_>,
    backend_size_for_capture: Size<i32, Physical>,
    scale: f64,
    native: bool,
) {
    if state.selecting && state.frozen.is_none() {
        let result = (|| -> Result<_, Box<dyn std::error::Error>> {
            let size = backend_size_for_capture;
            let (mut rgba, flipped) =
                read_pixels(renderer, framebuffer, Rectangle::from_size(size), native)?;
            if flipped {
                mywm::capture::flip_rgba(&mut rgba, size.w as u32, size.h as u32)?;
            }
            eprintln!("Frozen screenshot: {}x{}", size.w, size.h);
            let rgba = std::sync::Arc::new(rgba);
            let memory = smithay::backend::renderer::element::memory::MemoryBuffer::from_shared_rgba(
                rgba.clone(), (size.w, size.h),
            ).ok_or("invalid frozen readback")?;
            let buffer = MemoryRenderBuffer::from_memory(memory, 1, Transform::Normal, None);
            Ok((rgba, size.w as u32, size.h as u32, buffer))
        })();
        match result {
            Ok(f) => state.frozen = Some(f),
            Err(e) => {
                fail_capture(state, &e.to_string());
            }
        }
        return;
    }
    if state.pending_frame.is_none() && std::mem::take(&mut state.screenshot) {
        let physical = backend_size_for_capture;
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let crop = state.capture_region.take().and_then(|(a, b)| {
                mywm::capture::region(
                    a.x,
                    a.y,
                    b.x,
                    b.y,
                    scale,
                    physical.w as u32,
                    physical.h as u32,
                )
            });
            let Some((x, y, w, h)) = crop else {
                return Err("invalid capture region".into());
            };
            let frame = if let Some((rgba, fw, fh, _)) = state.frozen.take() {
                mywm::capture::SharedFrame {
                    rgba,
                    width: fw,
                    height: fh,
                    flipped: false,
                    crop: (x, y, w, h),
                    copies: 1,
                    remote: state.ipc_capture.take(),
                    clipboard_lock_epoch:state.clipboard_lock_epoch,
                }
            } else {
                let (rgba, flipped) = read_pixels(
                    renderer,
                    framebuffer,
                    Rectangle::new(
                        (
                            x as i32,
                            if native {
                                y as i32
                            } else {
                                physical.h - y as i32 - h as i32
                            },
                        )
                            .into(),
                        (w as i32, h as i32).into(),
                    ),
                    native,
                )?;
                mywm::capture::SharedFrame {
                    rgba: rgba.into(),
                    width: w,
                    height: h,
                    flipped,
                    crop: (0, 0, w, h),
                    copies: state.full_shots.max(1),
                    remote: state.ipc_capture.take(),
                    clipboard_lock_epoch:state.clipboard_lock_epoch,
                }
            };
            state.full_shots = 0;
            submit_capture(state, frame);
            Ok(())
        })();
        if let Err(e) = result {
            fail_capture(state, &e.to_string());
        }
    }
}

thread_local! {static CURSOR:std::cell::RefCell<Option<(u32,MemoryRenderBuffer)>>=const{std::cell::RefCell::new(None)};}
fn cursor_buffer(raster: u32) -> MemoryRenderBuffer {
    let buffer = CURSOR.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.as_ref().is_none_or(|(scale, _)| *scale != raster) {
            *cache = Some((raster, make_cursor(raster)));
        }
        cache.as_ref().unwrap().1.clone()
    });
    buffer
}
fn make_cursor(raster: u32) -> MemoryRenderBuffer {
    let mut pix = tiny_skia::Pixmap::new(16 * raster, 22 * raster).unwrap();
    let mut path = tiny_skia::PathBuilder::new();
    path.move_to(1., 1.);
    path.line_to(1., 19.);
    path.line_to(6., 14.);
    path.line_to(10., 21.);
    path.line_to(13., 19.);
    path.line_to(9., 12.);
    path.line_to(15., 12.);
    path.close();
    let path = path.finish().unwrap();
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(255, 255, 255, 255);
    let transform = tiny_skia::Transform::from_scale(raster as f32, raster as f32);
    pix.fill_path(&path, &paint, tiny_skia::FillRule::Winding, transform, None);
    paint.set_color_rgba8(0, 0, 0, 255);
    pix.stroke_path(
        &path,
        &paint,
        &tiny_skia::Stroke {
            width: 1.,
            ..Default::default()
        },
        transform,
        None,
    );
    pixels(pix, raster)
}

struct LockKey {time:crate::panel::TimeText,count:usize,pending:bool,failed:bool,raster:u32,senders:Vec<String>,players:Vec<String>}
// Header labels are sets, so duplicate applications and arrival order must
// not invalidate the cache. Compare borrowed names with the sorted saved set.
fn name_set_matches(names:&[String],visit:impl FnOnce(&mut dyn FnMut(&str)))->bool{
    let mut seen=smallvec::SmallVec::<[bool;64]>::new();seen.resize(names.len(),false);let mut same=true;
    visit(&mut |name|{if let Ok(i)=names.binary_search_by(|s|s.as_str().cmp(name)){seen[i]=true;}else{same=false;}});
    same&&seen.into_iter().all(|v|v)
}
fn playing_names(state:&MyWm,mut visit:impl FnMut(&str)){
    for m in &state.media_players{if m.playing{if let Some(name)=m.bus.strip_prefix("org.mpris.MediaPlayer2.").and_then(|s|s.split('.').next()){visit(name);}}}
}
pub fn lock_overlay(
    state: &MyWm,
    renderer: &mut GlesRenderer,
    output: &Output,
    font: &Option<fontdue::Font>,
) -> Vec<MemoryRenderBufferRenderElement<GlesRenderer>> {
    ACTIVE_NOTICE_RETRY.with(|r|r.set(false));
    ACTIVE_NOTICES.with(|c|c.borrow_mut().take());
    prune_preview_owner_change(state);
    let scale = output.current_scale().fractional_scale();
    let raster = (scale.ceil() as u32).max(1);
    let Some(g)=state.space.output_geometry(output) else {return Vec::new();};
    let size=g.size;
    if size.w<=0||size.h<=0{return Vec::new();}
    let pos = state.lock_pointer - g.loc.to_f64();
    let x = pos.x.clamp(0., (size.w - 2).max(0) as f64);
    let y = pos.y.clamp(0., (size.h - 2).max(0) as f64);
    let mut elements = Vec::new();
    let cursor=crate::cursor::named(renderer,smithay::input::pointer::CursorIcon::Default,(x,y).into(),scale)
        .or_else(||MemoryRenderBufferRenderElement::from_buffer(renderer,(x*scale,y*scale),&cursor_buffer(raster),None,None,None,Kind::Cursor).ok());
    if let Some(cursor)=cursor{elements.push(cursor);}
    let Some(font) = font else {
        return elements;
    };
    SUBMENU.with(|c| *c.borrow_mut() = None);
    LAUNCHER_CACHE.with(|c| *c.borrow_mut() = None);
    SETTINGS_CACHE.with(|c| *c.borrow_mut() = None);
    PANEL_CACHE.with(|c| *c.borrow_mut() = None);
    REGIONS.with(|c| *c.borrow_mut() = Default::default());
    let buffer = LOCK_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let count = state
            .lock_password
            .iter()
            .filter(|b| **b & 0xc0 != 0x80)
            .count()
            .min(18);
        let time=crate::panel::clock_text();
        if let Some((old,buf))=cache.as_ref(){
            if old.time==time&&old.count==count&&old.pending==state.auth_pending&&old.failed==state.auth_failed&&old.raster==raster
                &&name_set_matches(&old.senders,|visit|{if let Some(s)=&state.notices{s.visit_senders(visit);}})
                &&name_set_matches(&old.players,|visit|playing_names(state,visit)){return buf.clone();}
        }
        let senders=state.notices.as_ref().map(|s|s.senders()).unwrap_or_default();
        let players=state.media_players.iter().filter(|m|m.playing).filter_map(|m|m.bus.strip_prefix("org.mpris.MediaPlayer2.")?.split('.').next()).collect::<std::collections::BTreeSet<_>>().into_iter().map(str::to_owned).collect::<Vec<_>>();
        let mut labels=[String::new(),String::new()];if !senders.is_empty(){labels[0]=format!("Notifications   {}",senders.join(" · "));}if !players.is_empty(){labels[1]=format!("Playing   {}",players.join(" · "));}
        let key=LockKey{time,count,pending:state.auth_pending,failed:state.auth_failed,raster,senders,players};
        let pix = mywm::ui::lock_panel(
            font,
            count,
            state.auth_pending,
            state.auth_failed,
            raster,
            &key.time.display(),
            &labels,
        );
        let buffer = update_pixels(
            cache
                .take()
                .filter(|(old, _)| old.raster == raster)
                .map(|(_, b)| b),
            pix,
            raster,
        );
        *cache = Some((key, buffer.clone()));
        buffer
    });
    let fit = (size.w as f64 / 640.).min(size.h as f64 / 456.).min(1.);
    let w = ((640. * fit).round() as i32).max(1);
    let h = ((456. * fit).round() as i32).max(1);
    elements.extend(MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        (
            ((size.w - w) / 2) as f64 * scale,
            ((size.h - h) / 2) as f64 * scale,
        ),
        &buffer,
        None,
        Some(Rectangle::from_size((640., 456.).into())),
        Some((w, h).into()),
        Kind::Unspecified,
    ));
    elements
}

pub fn frozen_element(
    state: &MyWm,
    renderer: &mut GlesRenderer,
    output: &Output,
) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
    let (_, width, height, buffer) = state.frozen.as_ref()?;
    let size = state.space.output_geometry(output)?.size;
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        (0., 0.),
        buffer,
        None,
        // The snapshot has buffer scale 1. A missing source uses the logical
        // destination size, cropping high-DPI previews to the upper left.
        Some(Rectangle::from_size((*width as f64, *height as f64).into())),
        Some(size),
        Kind::Unspecified,
    )
    .ok()
}

pub(crate) fn quick_panel_visible(state:&MyWm)->bool {
    state.quick_panel.is_some() || state.wireless_menu.is_some() || state.logout_confirm
}
pub fn drawer_open(state: &MyWm) -> bool {
    state.menu.is_some()
        || state.quick_panel.is_some()
        || state.settings_menu.is_some()
        || state.wireless_menu.is_some()
        || state.clipboard_menu.is_some()
        || state.notice_history
        || state.timer_menu.is_some()
        || state.logout_confirm
}

type RegionKey = (Vec<(String, String)>, bool, u32, u32);
#[derive(Clone,Copy,PartialEq,Eq)]
struct HistoryMeta { notifications:bool, expanded:bool, raster:u32, height:u32, width:u32, offset:usize, top:usize, total:usize, revision:u64 }
struct HistoryRegionKey { meta:HistoryMeta, query:String, rows:Vec<(String,String)>, ready:Vec<bool> }
#[derive(Clone,Copy,PartialEq,Eq)]
struct ClipboardRegionKey {generation:u64,image_present:bool,raster:u32,height:u32}
#[derive(Clone,Copy,PartialEq,Eq)]
struct ClockRegionKey {time:crate::panel::TimeText,raster:u32,workspace:usize,page:usize}
struct RunningRegionKey {names:Vec<String>,raster:u32}
enum CachedRegionKey { Generic(RegionKey), History(HistoryRegionKey), Clipboard(ClipboardRegionKey),Clock(ClockRegionKey),Running(RunningRegionKey) }
impl CachedRegionKey { fn raster(&self)->u32 { match self { Self::Generic(k)=>k.2,Self::History(k)=>k.meta.raster,Self::Clipboard(k)=>k.raster,Self::Clock(k)=>k.raster,Self::Running(k)=>k.raster } } }
type HistoryRow=(u64,String,String,bool);
fn history_region_matches(key:&HistoryRegionKey,meta:HistoryMeta,query:&str,rows:&[HistoryRow],mut ready:impl FnMut(u64)->bool)->bool {
    key.meta==meta && key.query.as_str()==query && key.rows.len()==rows.len() && key.ready.len()==rows.len()
        && key.rows.iter().zip(rows).all(|((a,b),(_,x,y,_))|a==x && b==y)
        && key.ready.iter().zip(rows).all(|(&old,(id,..))|old==ready(*id))
}
fn history_region(index:usize,meta:HistoryMeta,query:&str,rows:&[HistoryRow],mut preview_for:impl FnMut(u64)->Option<Preview>,draw:impl FnOnce(&[(String,String)],&[Option<Preview>])->tiny_skia::Pixmap)->MemoryRenderBuffer {
    REGIONS.with(|c| {
        let mut slots=c.borrow_mut();
        if let Some((CachedRegionKey::History(key),b))=&slots[index] {
            if history_region_matches(key,meta,query,rows,|id|preview_for(id).is_some()){return b.clone();}
        }
        let icons:Vec<_>=rows.iter().map(|(id,..)|preview_for(*id)).collect();
        let key=HistoryRegionKey {meta,query:query.to_owned(),rows:rows.iter().map(|(_,a,b,_)|(a.clone(),b.clone())).collect(),ready:icons.iter().map(Option::is_some).collect()};
        let pix=draw(&key.rows,&icons);
        let b=update_pixels(slots[index].take().filter(|(old,_)|old.raster()==meta.raster).map(|(_,b)|b),pix,meta.raster);
        slots[index]=Some((CachedRegionKey::History(key),b.clone()));b
    })
}
thread_local! {static REGIONS:std::cell::RefCell<[Option<(CachedRegionKey,MemoryRenderBuffer)>;5]>=Default::default();}
fn cached_region<K>(index:usize,raster:u32,mut input:K,
    hit:impl FnOnce(&CachedRegionKey,&mut K)->bool,
    build:impl FnOnce(K)->(CachedRegionKey,tiny_skia::Pixmap))->MemoryRenderBuffer {
    REGIONS.with(|c|{
        let mut slots=c.borrow_mut();
        if let Some((old,b))=&slots[index]{if hit(old,&mut input){return b.clone();}}
        let (key,pix)=build(input);
        let b=update_pixels(slots[index].take().filter(|(old,_)|old.raster()==raster).map(|(_,b)|b),pix,raster);
        slots[index]=Some((key,b.clone()));b
    })
}
fn region(index:usize,key:RegionKey,draw:impl FnOnce(&RegionKey)->tiny_skia::Pixmap)->MemoryRenderBuffer {
    cached_region(index,key.2,key,|old,new|matches!(old,CachedRegionKey::Generic(prev) if prev==&*new),|key|{
        let pix=draw(&key);(CachedRegionKey::Generic(key),pix)
    })
}
fn clock_region(time:crate::panel::TimeText,raster:u32,font:&fontdue::Font,workspace:usize,page:usize)->MemoryRenderBuffer{
    let incoming=ClockRegionKey{time,raster,workspace,page};cached_region(1,raster,incoming,|old,key|matches!(old,CachedRegionKey::Clock(prev) if prev==key),|key|{
        let pix=mywm::ui::workspace_header(font,raster,&key.time.display(),key.workspace,key.page);(CachedRegionKey::Clock(key),pix)
    })
}
fn running_region(state:&MyWm,raster:u32,font:&fontdue::Font)->MemoryRenderBuffer{
    let page=state.background_page();
    cached_region(2,raster,page,|old,page|{
        let CachedRegionKey::Running(key)=old else{return false;};
        key.raster==raster&&if page.is_empty(){key.names.is_empty()}else{
            key.names.len()==page.len()&&key.names.iter().zip(page.iter()).all(|(name,item)|name==&item.title)
        }
    },|page|{
        let names=page.iter().map(|item|item.title.clone()).collect::<Vec<_>>();
        let pix=if names.is_empty(){mywm::ui::background_empty_header(font,raster)}else{mywm::ui::header(font,raster,&names,false)};
        (CachedRegionKey::Running(RunningRegionKey{names,raster}),pix)
    })
}
fn clipboard_region(key:ClipboardRegionKey,draw:impl FnOnce()->tiny_skia::Pixmap)->MemoryRenderBuffer {
    cached_region(4,key.raster,key,|old,new|matches!(old,CachedRegionKey::Clipboard(prev) if *prev==*new),
        |key|(CachedRegionKey::Clipboard(key),draw()))
}

// Cache visible popups by authoritative notification generation and raster.
// Only newly ready image previews replace their card; cursor/other UI changes
// reuse the existing cards and their imported textures.
struct NoticeCard{
    title:String,body:String,image:Option<std::sync::Arc<Vec<u8>>>,
    ready:bool,buffer:MemoryRenderBuffer,
}
struct ActiveNotices{
    key:(u64,usize,u32,mywm::policy::Theme),cards:Vec<NoticeCard>,
}
thread_local!{
    static ACTIVE_NOTICES:std::cell::RefCell<Option<ActiveNotices>>=const{std::cell::RefCell::new(None)};
    static ACTIVE_NOTICE_RETRY:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};
}
pub fn active_notices_pending()->bool{
    ACTIVE_NOTICE_RETRY.with(|r|r.get())||ACTIVE_NOTICES.with(|c|c.borrow().as_ref().is_some_and(|c|c.cards.iter().any(|n|!n.ready)))
}
// Both backdrop rectangles and popup raster keys must use the same
// shared card height/step and logical extent. Never use a stale 72px pitch.
pub(crate) fn active_notice_limit(height:i32)->usize{
    (height.saturating_sub(8).max(0)/mywm::ui::NOTICE_STEP) as usize
}
pub(crate) fn active_notice_rect(width:i32,index:usize)->Rectangle<i32,smithay::utils::Logical>{
    Rectangle::new((width-328,8+index as i32*mywm::ui::NOTICE_STEP).into(),
        (320,mywm::ui::NOTICE_HEIGHT).into())
}
// Preserve exact cached card geometry during ordinary read contention,
// but never retain a cache the popup renderer itself would refuse.
pub(crate) fn active_notice_region_count(service:&mywm::notifications::NotificationService,limit:usize,
    raster:u32,theme:mywm::policy::Theme)->usize{
    if let Some(count)=service.try_active_count(){return count.min(limit);}
    let key=(service.revision(),limit,raster,theme);
    ACTIVE_NOTICES.with(|c|c.borrow().as_ref().filter(|c|c.key==key).map_or(0,|c|c.cards.len()))
}
#[test]
fn active_popup_geometry_uses_shared_pitch_for_rectangles_and_cache_limit(){
    assert_eq!(active_notice_limit(0),0);
    assert_eq!(active_notice_limit(720),12);
    let first=active_notice_rect(1280,0);
    let second=active_notice_rect(1280,1);
    let last=active_notice_rect(1280,active_notice_limit(720)-1);
    assert_eq!((first.loc.x,first.loc.y,first.size.w,first.size.h),(952,8,320,52));
    assert_eq!(second.loc.y-first.loc.y,mywm::ui::NOTICE_STEP);
    assert_eq!(last.loc.y+last.size.h,687);
    assert!(last.loc.y+last.size.h<=720);
}
fn active_notice_buffers(service:&mywm::notifications::NotificationService,limit:usize,raster:u32,theme:mywm::policy::Theme,font:&fontdue::Font,mut visit:impl FnMut(usize,&MemoryRenderBuffer)){
    ACTIVE_NOTICES.with(|cache|{
        let mut cache=cache.borrow_mut();
        let key=(service.revision(),limit,raster,theme);
        if cache.as_ref().is_none_or(|c|c.key!=key){
            let Some((revision,rows))=service.try_active_rows(limit) else {
                // The cached key mismatches the current revision, raster or
                // extent: do not draw potentially dismissed/stale cards.
                // Existing native 100ms cadence services one obligation;
                // notifier publication also wakes the compositor normally.
                *cache=None;
                ACTIVE_NOTICE_RETRY.with(|r|r.set(true));
                return;
            };
            let cards=rows.into_iter().map(|(_,title,body,image)|{
                let slot=image.as_ref().and_then(preview);
                let img=slot.as_ref().and_then(|s|s.get()).and_then(|v|v.as_ref());
                let buffer=pixels(mywm::ui::notice(theme,&title,&body,font,raster,img),raster);
                NoticeCard{title,body,ready:image.is_none()||slot.is_some(),image,buffer}
            }).collect();
            *cache=Some(ActiveNotices{key:(revision,limit,raster,theme),cards});
        }
        ACTIVE_NOTICE_RETRY.with(|r|r.set(false));
        if let Some(c)=cache.as_mut(){
            for (i,card) in c.cards.iter_mut().enumerate(){
                if !card.ready{
                    if let Some(slot)=card.image.as_ref().and_then(preview){
                        card.ready=true;
                        if let Some(Some(img))=slot.get(){
                            card.buffer=pixels(mywm::ui::notice(theme,&card.title,&card.body,font,raster,Some(img)),raster);
                        }
                    }
                }
                visit(i,&card.buffer);
            }
        }
    });
}
#[test]
fn active_notice_cache_hit_has_no_allocation(){
    let dir=tempfile::tempdir().unwrap();
    let service=mywm::notifications::NotificationService::new(dir.path().join("notices")).unwrap();
    service.post("Title","Body").unwrap();
    let font=mywm::ui::font().expect("font");
    let mut count=0;
    active_notice_buffers(&service,4,1,mywm::policy::Theme::Dark,&font,|_,_|count+=1);
    assert_eq!(count,1);
    let hit=cache_tests::count_allocations(||for _ in 0..100{
        active_notice_buffers(&service,4,1,mywm::policy::Theme::Dark,&font,|_,buffer|{std::hint::black_box(buffer);});
    });
    assert_eq!(hit,[0,0,0]);
    ACTIVE_NOTICES.with(|c|c.borrow_mut().take());
}

// Weak references let clipboard/history eviction release original payloads.
// A bounded worker decodes only visible previews and wakes on completion.
type Preview = std::sync::Arc<std::sync::OnceLock<Option<tiny_skia::Pixmap>>>;
#[derive(Clone)]
enum ImageRef {
    Raw(std::sync::Weak<Vec<u8>>),
    History(std::sync::Weak<mywm::clipboard_blob::ClipboardBlob>),
}
impl ImageRef {
    fn ptr_eq(&self,other:&Self)->bool{
        match(self,other){
            (Self::Raw(a),Self::Raw(b))=>a.ptr_eq(b),
            (Self::History(a),Self::History(b))=>a.ptr_eq(b),
            _=>false,
        }
    }
    fn alive(&self)->bool{
        match self{Self::Raw(bytes)=>bytes.strong_count()!=0,Self::History(blob)=>blob.strong_count()!=0}
    }
    fn load(&self)->Option<std::sync::Arc<Vec<u8>>>{
        match self{Self::Raw(bytes)=>bytes.upgrade(),Self::History(blob)=>blob.upgrade()?.load().ok()}
    }
}
// A queued job is not a presentation owner. A retired cache entry can drop
// its cell before the worker decodes, and the worker must not wake for a
// result that nobody still owns. A racing final completion may yield one
// harmless wake; there is no polling, retry or new timer.
type WeakPreview=std::sync::Weak<std::sync::OnceLock<Option<tiny_skia::Pixmap>>>;
type PreviewOwnerEpoch=(u64,Option<u64>,bool,bool,bool);
fn preview_completion_wanted(source:&ImageRef,slot:&Preview)->bool{
    source.alive()&&std::sync::Arc::strong_count(slot)>1
}
struct Previews {
    jobs: std::sync::mpsc::SyncSender<(ImageRef,u32,WeakPreview,Option<smithay::reexports::calloop::LoopSignal>)>,
    entries: std::collections::VecDeque<(ImageRef,u32,Preview)>,
    owner_epoch:Option<PreviewOwnerEpoch>,
}
impl Previews {
    fn prune_expired(&mut self){self.entries.retain(|(source,_,_)|source.alive());}
    fn prune_owner_change(&mut self,epoch:PreviewOwnerEpoch){
        if self.owner_epoch!=Some(epoch){self.owner_epoch=Some(epoch);self.prune_expired();}
    }
}
impl Default for Previews {
    fn default() -> Self {
        let (jobs,rx)=std::sync::mpsc::sync_channel::<(ImageRef,u32,WeakPreview,Option<smithay::reexports::calloop::LoopSignal>)>(32);
        mywm::worker::spawn(move||{
            while let Ok((source,size,slot,wake))=rx.recv(){
                let Some(slot)=slot.upgrade() else {continue;};
                let image=source.load().and_then(|bytes|mywm::ui::thumbnail(&bytes,size));
                let _=slot.set(image);
                if preview_completion_wanted(&source,&slot){if let Some(wake)=wake{wake.wakeup();}}
            }
        });
        Self{jobs,entries:Default::default(),owner_epoch:None}
    }
}
// A pure owner-retirement check never starts the image worker.
thread_local! {static PREVIEWS:std::cell::RefCell<Option<Previews>>=const{std::cell::RefCell::new(None)};}
fn prune_expired_previews(){PREVIEWS.with(|c|if let Some(cache)=c.borrow_mut().as_mut(){cache.prune_expired();});}
fn prune_preview_owner_change(state:&MyWm){
    let epoch=(state.clipboard_generation,state.notices.as_ref().map(|n|n.revision()),drawer_open(state),state.frozen.is_some(),state.locked);
    PREVIEWS.with(|c|if let Some(cache)=c.borrow_mut().as_mut(){cache.prune_owner_change(epoch);});
}
thread_local! {static PREVIEW_WAKE:std::cell::RefCell<Option<smithay::reexports::calloop::LoopSignal>>=const{std::cell::RefCell::new(None)};}
fn preview_source(weak:ImageRef,size:u32)->Option<Preview>{
    PREVIEWS.with(|cache|{
        let mut cache=cache.borrow_mut();
        let c=cache.get_or_insert_with(Previews::default);
        if let Some(i)=c.entries.iter().position(|(k,s,_)|*s==size&&k.ptr_eq(&weak)){
            let entry=c.entries.remove(i)?;
            let ready=entry.2.get().is_some().then(||entry.2.clone());
            c.entries.push_front(entry);
            return ready;
        }
        c.prune_expired();
        let slot=Preview::default();
        if c.jobs.try_send((weak.clone(),size,std::sync::Arc::downgrade(&slot),PREVIEW_WAKE.with(|w|w.borrow().clone()))).is_ok(){
            c.entries.push_front((weak,size,slot));c.entries.truncate(64);
        }
        None
    })
}
fn preview(bytes:&std::sync::Arc<Vec<u8>>)->Option<Preview>{
    preview_source(ImageRef::Raw(std::sync::Arc::downgrade(bytes)),96)
}
fn clipboard_preview(blob:&mywm::clipboard_blob::Blob,size:u32)->Option<Preview>{
    preview_source(ImageRef::History(std::sync::Arc::downgrade(blob)),size)
}

#[test]
fn expired_preview_sources_retire_without_dropping_live_reuse_or_waking_retired_jobs(){
    use std::sync::Arc;
    let (jobs,_rx)=std::sync::mpsc::sync_channel(1);
    let mut cache=Previews{jobs,entries:Default::default(),owner_epoch:None};
    let live=Arc::new(vec![1]);let dead=Arc::new(vec![2]);
    let live_ref=ImageRef::Raw(Arc::downgrade(&live));let dead_ref=ImageRef::Raw(Arc::downgrade(&dead));
    let live_slot=Preview::default();let dead_slot=Preview::default();let queued_dead=Arc::downgrade(&dead_slot);
    cache.entries.push_back((live_ref.clone(),96,live_slot.clone()));cache.entries.push_back((dead_ref,96,dead_slot));
    let epoch=(1,Some(1),true,false,false);cache.prune_owner_change(epoch);assert_eq!(cache.entries.len(),2);
    drop(dead);
    // No per-frame scan for the same epoch. The actual source change retires
    // the obsolete cell; a queued job now cannot even begin decoding it.
    cache.prune_owner_change(epoch);assert_eq!(cache.entries.len(),2);
    cache.prune_owner_change((1,Some(2),true,false,false));assert_eq!(cache.entries.len(),1);
    assert!(queued_dead.upgrade().is_none()&&Arc::ptr_eq(&cache.entries[0].2,&live_slot));
    let worker=live_slot.clone();assert!(preview_completion_wanted(&live_ref,&worker));
    cache.entries.clear();drop(live_slot);assert!(!preview_completion_wanted(&live_ref,&worker));
    // An in-flight source can also die even if a cache cell is still held.
    let other_owner=worker.clone();drop(live);assert!(!preview_completion_wanted(&live_ref,&worker));drop(other_owner);
}
