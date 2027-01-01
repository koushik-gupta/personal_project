//! Local recognition only. A focused board, readable mode/counter and a
//! unique selection highlight are mandatory. Never send a crop to a provider.
use super::*;
use glide_cursor::{capture_raw_bgra_frame,ScreenResolution,ScreenshotScope};
use glide_uia::Rect;
type Reading=(Grid,Grid,usize,[Rect;81]);
type Mask=[bool;16*24];

fn normalize(points:&[(usize,usize)])->Option<Mask>{
 let l=points.iter().map(|p|p.0).min()?;
 let t=points.iter().map(|p|p.1).min()?;
 let w=points.iter().map(|p|p.0).max()?+1-l;
 let h=points.iter().map(|p|p.1).max()?+1-t;
 if w<3||h<10||w>=h{return None}
 let mut raster=vec![false;w*h];
 for &(x,y) in points{raster[(y-t)*w+x-l]=true}
 Some(std::array::from_fn(|i|raster[((i/16*2+1)*h/48)*w+(i%16*2+1)*w/32]))
}
fn recognize(points:&[(usize,usize)])->Result<u8>{
 static TEMPLATES:std::sync::OnceLock<Vec<(u8,Mask)>>=std::sync::OnceLock::new();
 let templates=TEMPLATES.get_or_init(||{
 let mut glyphs=Vec::new();
 for bold in [false,true]{
 if let Some(font)=glide_cursor::typography::inter(bold){
 for d in 1..=9{
 for sz in [22.,30.,40.]{
 let (m,alpha)=font.rasterize((b'0'+d) as char,sz);
 let pts=alpha.iter().enumerate().filter(|(_,a)|**a>105).map(|(i,_)|(i%m.width,i/m.width)).collect::<Vec<_>>();
 if let Some(mask)=normalize(&pts){glyphs.push((d,mask))}
 }
 }
 }
 }
 glyphs
 });
 let mask=normalize(points).context("Unreadable digit or pencil marks")?;
 let mut score=[usize::MAX;10];
 for (d,reference) in templates{
 let distance=reference.iter().zip(mask.iter()).filter(|(x,y)|x!=y).count();
 score[*d as usize]=score[*d as usize].min(distance);
 }
 let mut order=[1usize,2,3,4,5,6,7,8,9];
 order.sort_unstable_by_key(|&i|score[i]);
 ensure!(score[order[0]]<=63&&score[order[1]]>=score[order[0]]+13,"Uncertain canvas digit");
 Ok(order[0] as u8)
}
fn scan(data:&[u8],w:usize,h:usize,r:Rect)->Result<Reading>{
 ensure!(w>=225&&h>=225&&data.len()==w*h*4,"Invalid canvas capture");
 let rgb=|x:usize,y:usize|{let i=4*(y*w+x);[data[i+2] as i32,data[i+1] as i32,data[i] as i32]};
 // Collapse continuous strokes, then require ten evenly spaced grid lines on each axis.
 let lines=|vertical:bool|->Result<Vec<usize>>{
 let (len,cross)=if vertical{(w,h)}else{(h,w)};
 let mut peaks=Vec::new();
 let mut start=None;
 for i in 0..=len{
 let ink=i<len&&(0..cross).filter(|&j|{
 let sample=|k|if vertical{rgb(k,j)}else{rgb(j,k)};
 let val=sample(i)[1];
 val<145 || (val<233 && (sample((i+4).min(len-1))[1].max(sample(i.saturating_sub(4))[1])-val)>14)
 }).count()*10>cross*6;
 if ink{start.get_or_insert(i);}else if let Some(first)=start.take(){peaks.push((first+i-1)/2)}
 }
 ensure!(peaks.len()==10&&peaks[9]-peaks[0]>=len*8/10,"No complete grid");
 let pitch=(peaks[9]-peaks[0])/9;
 ensure!(peaks.windows(2).all(|v|(v[1]-v[0]).abs_diff(pitch)<=3),"Irregular grid");
 Ok(peaks)
 };
 let xs=lines(true)?;let ys=lines(false)?;
 ensure!((xs[9]-xs[0]).abs_diff(ys[9]-ys[0])<9,"Distorted canvas");
 let mut digits=[0;81];let mut fixed=[0;81];let mut cells=[Rect::default();81];
 let mut highlight=Vec::new();
 for i in 0..81{
 let (x,y)=(xs[i%9],ys[i/9]);
 let (right,bottom)=(xs[i%9+1],ys[i/9+1]);
 let (dx,dy)=((right-x)/8,(bottom-y)/8);
 let sx=|v:usize|r.left+v as i32*r.width()/w as i32;
 let sy=|v:usize|r.top+v as i32*r.height()/h as i32;
 cells[i]=Rect{left:sx(x),right:sx(right),top:sy(y),bottom:sy(bottom)};
 let bg=rgb(x+dx,y+dy);
 ensure!(bg[1]>160,"Unsupported background");
 highlight.push((bg[2]-bg[0],i));
 let mut ink=Vec::new();let mut blue=0;
 for py in y+dy..bottom-dy{
 for px in x+dx..right-dx{
 let v=rgb(px,py);
 if bg[1]-v[1]>60 {
 ink.push((px,py));
 if v[2]-v[0]>90{blue+=1}
 }
 }
 }
 if ink.is_empty(){continue}
 ensure!(ink.last().unwrap().1-ink[0].1>=(bottom-y)*3/10,"Possible cell notes");
 digits[i]=recognize(&ink)?;
 if blue*5<=ink.len(){fixed[i]=digits[i]}else{ensure!(blue*5>=ink.len()*3,"Unclear clue color")}
 }
 highlight.sort_unstable();
 ensure!(highlight[80].0>=30&&highlight[80].0-highlight[79].0>=12,"Select one puzzle cell");
 Ok((digits,fixed,highlight[80].1,cells))
}
pub(super) fn read(s:&UiSnapshot)->Result<Reading>{
 let mut candidates=s.nodes.iter().filter(|n|n.has_focus && !matches!(n.role.as_str(),"doc"|"edit"|"btn") && (225..=2400).contains(&n.rect.width())&&(n.rect.width()-n.rect.height()).abs()<=20);
 let r=candidates.next().context("Focus the Sudoku canvas")?.rect;
 ensure!(candidates.next().is_none() && s.window.rect.contains_point(r.left,r.top)&&s.window.rect.contains_point(r.right-1,r.bottom-1),"Ambiguous or clipped board");
 ensure!(glide_cursor::foreground_window_rect().is_some_and(|w|w.0==s.window.hwnd),"Lost puzzle focus");
 let f=capture_raw_bgra_frame(ScreenResolution::P720,ScreenshotScope::Region{left:r.left,top:r.top,width:r.width(),height:r.height()})?;
 ensure!((f.orig_left,f.orig_top,f.orig_width,f.orig_height)==(r.left,r.top,r.width(),r.height()),"Clipped capture");
 tracing::info!(bytes_captured=f.bgra.len(),"Sudoku crop");
 scan(&f.bgra,f.width as usize,f.height as usize,r)
}
#[test]
fn canvas_geometry_clue_entry_and_ambiguity(){
 let mut data=vec![255;451*451*4];
 for y in 0..451{for x in 0..451{
 let i=(y*451+x)*4;
 if x%50==0||y%50==0{data[i..i+3].fill(80)}else if (100..150).contains(&x)&&y<50{data[i+2]=175;data[i+1]=215}
 }}
 for (col,d) in "123456789".chars().enumerate(){
 let (m,a)=glide_cursor::typography::inter(false).unwrap().rasterize(d,30.);
 for (i,&alpha) in a.iter().enumerate(){if alpha>105{
 let j=4*((12+i/m.width)*451+col*50+14+i%m.width);
 data[j..j+3].copy_from_slice(if col==1{&[220,90,20]}else{&[65,45,25]});
 }}
 }
 let r=Rect{left:100,top:10,right:551,bottom:461};
 let (d,f,sel,c)=scan(&data,451,451,r).unwrap();
 assert_eq!(d[..9],[1,2,3,4,5,6,7,8,9]);assert_eq!(f[..3],[1,0,3]);assert_eq!(sel,2);assert_eq!(c[80].center(),(525,435));
 data.fill(255);assert!(scan(&data,451,451,r).is_err());
}
