use std::{collections::HashMap, hash::BuildHasherDefault};

use crate::vars::PAGE_SIZE;

use super::{MaxPagesError, Page, PageMap};


impl Page {
    /// # Panics
    /// If `pagesize` is 0.
    pub fn new_with_custom_pagesize(pagesize:usize) -> Self{
        assert!(pagesize > 0, "page size must not be 0");
        let page:PageMap =
        HashMap::with_capacity_and_hasher(2, BuildHasherDefault::default());
        Self { page, pagesize ,..Default::default()}
    }

    /// Caps how many pages this memory may allocate. `None` removes the cap. The cap is only
    /// checked when a *new* page would be allocated (a write into an already-allocated page never
    /// fails); a write that would need page `max + 1` returns [`MaxPagesError`] instead of
    /// panicking.
    pub fn set_max_pages(&mut self, max:Option<usize>){
        self.max_pages = max;
    }


    pub(crate) fn create_new_page(&mut self,page:usize) -> Result<(), MaxPagesError>{
        if let Some(max) = self.max_pages {
            if self.page.len() >= max {
                return Err(MaxPagesError);
            }
        }
        self.add_page(page);
        Ok(())
    }
    
    fn add_page(&mut self,page:usize){
        let v = vec![0;self.pagesize];
        self.page.insert(page, v);
    }

}


impl Default for Page{
    fn default() -> Self {
        let page:PageMap =
        HashMap::with_capacity_and_hasher(2, BuildHasherDefault::default());
        Self { page, pagesize: PAGE_SIZE ,max_pages:None}
    }
}
